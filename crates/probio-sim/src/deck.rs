//! Sanitized SPICE deck builder from KiCad `SchematicDocument`, Virtual Bench overrides,
//! explicit `Sim.Params` (`ESR`/`DCR`/`Rser`) parasitic expansion, curated model injection,
//! the copper of the board, and warm-worker `.param` binding.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;

pub use probio_core::signal::sanitize_node_name;
use probio_core::signal::PlotData;
use probio_core::value::{parse_engineering_value, parse_kicad_component_value};
use probio_core::{ComponentId, NetId, PinId};
use probio_kicad::library::{battery_volts, is_battery};
use probio_kicad::part_data::bead_ohms;
use probio_kicad::{
    harvest_ratings, match_model, model_from_params, raw_spice_letter, sim_params, source_settings,
    source_wave, value_in_params, ChipLoad, ComponentClass, ModelMatch, SchematicComponent,
    SchematicDocument, SourceSettings,
};
use probio_mcu::{
    builtin_firmware_hex_for_variant, is_mcu_gpio_pin, read_firmware, Chips, Crystal, DeviceSpec,
    ElfSymbol, McuRunSpec, McuVariant, McuWatch, EXAMPLE_FIRMWARE,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::capacitors::as_built;
use crate::converters::{Converter, Corner, Nodes};
use crate::copper::wiring::Wiring;
use crate::instruments::strip_source_ac_stimulus;
use crate::parts;
use crate::regulators::{design_card, plan as plan_regulators};
use crate::sanitizer::{sanitize_spice_deck, sanitize_spice_token, SanitizeError, SanitizePolicy};
use crate::small_signal::{LoopInjection, LoopProbe, LOOP_PIN_NODE};
use crate::supply_names::{self, named_supplies};
use crate::vendor::{Library, Shelf};
use crate::{AnalysisKind, FaultMode};

/// What a capacitor has in series at the least when the board's copper is simulated. No real one has
/// less, and without any the copper and the capacitor ring for ever and the solver gives up.
const LEAST_ESR_OHM: f64 = 1e-3;

/// Leak from every node to ground unless overridden: 1 TΩ, the same as ngspice's own `gmin`.
/// Without it a node reached only through capacitors has no DC solution, and ngspice's last-resort
/// `OPtran` search can loop until the worker times out.
pub const DEFAULT_GSHUNT_S: f64 = 1e-12;

#[derive(Debug, Error)]
pub enum DeckError {
    #[error("security sanitizer rejected deck: {0}")]
    Sanitize(#[from] SanitizeError),
    #[error("nothing to simulate: no pin is connected to a net")]
    MissingGround,
    #[error("component `{0}` has insufficient connected pins for SPICE export")]
    DisconnectedComponent(String),
    #[error("component `{reference}` has unparseable value `{value}`: {reason}")]
    InvalidComponentValue {
        reference: String,
        value: String,
        reason: String,
    },
    #[error("AC source `{requested}` not found; sources in this schematic: {available}")]
    UnknownAcSource {
        requested: String,
        available: String,
    },
}

/// AC sweep spacing mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AcSweepKind {
    Decade,
    Octave,
    Linear,
}

/// The ideal parts in KiCad's `Simulation_SPICE.sp` that fit on one sheet symbol each. The op-amp is by
/// Holger Vogt, public domain.
const KICAD_BUILT_IN: [(&str, &str); 2] = [
    (
        "kicad_builtin_opamp",
        ".subckt kicad_builtin_opamp in+ in- vcc vee out params: POLE=20 GAIN=20k VOFF=10m ROUT=10
Voff in+ inoff dc {VOFF}
G10 0 int inoff in- 100u
R1 int 0 {GAIN/100u}
C1 int 0 {1/(6.28*(GAIN/100u)*POLE)}
Eout 2 0 int 0 1
Rout 2 out {ROUT}
Elow lee 0 vee 0 1
Ehigh lcc 0 vcc 0 1
Dlow lee int Dlimit
Dhigh int lcc Dlimit
.model Dlimit D N=0.01
.ends",
    ),
    (
        "kicad_builtin_vdiff",
        ".subckt kicad_builtin_vdiff in+ in- out
Emeas out 0 in+ in- 1
.ends",
    ),
];

/// Complete typed SPICE analysis directive (`FR-SIM-03`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AnalysisConfig {
    OperatingPoint,
    DcSweep {
        source: String,
        start: f64,
        stop: f64,
        step: f64,
    },
    AcSmallSignal {
        sweep: AcSweepKind,
        points: usize,
        f_start_hz: f64,
        f_stop_hz: f64,
    },
    Transient {
        step_s: f64,
        stop_s: f64,
        start_s: f64,
        max_step_s: Option<f64>,
        uic: bool,
    },
    Noise {
        output_node: String,
        input_source: String,
        points_per_dec: usize,
        f_start_hz: f64,
        f_stop_hz: f64,
    },
    TransferFunction {
        output_expr: String,
        input_source: String,
    },
    PoleZero {
        pos_in: String,
        neg_in: String,
        pos_out: String,
        neg_out: String,
        transfer_type: String,
    },
    TempSweep {
        temps_c: Vec<f64>,
    },
}

impl AnalysisConfig {
    #[must_use]
    pub const fn kind(&self) -> AnalysisKind {
        match self {
            Self::OperatingPoint | Self::TempSweep { .. } => AnalysisKind::OperatingPoint,
            Self::DcSweep { .. } => AnalysisKind::DcSweep,
            Self::AcSmallSignal { .. } => AnalysisKind::AcSmallSignal,
            Self::Transient { .. } => AnalysisKind::Transient,
            Self::Noise { .. } => AnalysisKind::Noise,
            Self::TransferFunction { .. } => AnalysisKind::TransferFunction,
            Self::PoleZero { .. } => AnalysisKind::PoleZero,
        }
    }

    /// Format the SPICE dot-card for this analysis.
    #[must_use]
    pub fn to_spice_card(&self) -> String {
        match self {
            Self::OperatingPoint => ".op".to_string(),
            Self::DcSweep {
                source,
                start,
                stop,
                step,
            } => format!(".dc {source} {start:e} {stop:e} {step:e}"),
            Self::AcSmallSignal {
                sweep,
                points,
                f_start_hz,
                f_stop_hz,
            } => {
                let kind = match sweep {
                    AcSweepKind::Decade => "dec",
                    AcSweepKind::Octave => "oct",
                    AcSweepKind::Linear => "lin",
                };
                format!(".ac {kind} {points} {f_start_hz:e} {f_stop_hz:e}")
            }
            Self::Transient {
                step_s,
                stop_s,
                start_s,
                max_step_s,
                uic,
            } => {
                let mut s = format!(".tran {step_s:e} {stop_s:e} {start_s:e}");
                if let Some(mx) = max_step_s {
                    let _ = write!(s, " {mx:e}");
                }
                if *uic {
                    s.push_str(" uic");
                }
                s
            }
            Self::Noise {
                output_node,
                input_source,
                points_per_dec,
                f_start_hz,
                f_stop_hz,
            } => format!(
                ".noise v({output_node}) {input_source} dec {points_per_dec} {f_start_hz:e} {f_stop_hz:e} 1"
            ),
            Self::TransferFunction {
                output_expr,
                input_source,
            } => format!(".tf {output_expr} {input_source}"),
            Self::PoleZero {
                pos_in,
                neg_in,
                pos_out,
                neg_out,
                transfer_type,
            } => format!(".pz {pos_in} {neg_in} {pos_out} {neg_out} {transfer_type} pz"),
            Self::TempSweep { temps_c } => {
                if temps_c.len() >= 2 {
                    let t0 = temps_c[0];
                    let t1 = temps_c[temps_c.len() - 1];
                    let step = ((t1 - t0) / u32::try_from(temps_c.len() - 1).map_or(1.0, f64::from))
                        .abs()
                        .max(0.5);
                    if t1 >= t0 {
                        format!(".dc temp {t0:.2} {t1:.2} {step:.2}")
                    } else {
                        format!(".dc temp {t0:.2} {t1:.2} -{step:.2}")
                    }
                } else if let Some(&first) = temps_c.first() {
                    format!(".temp {first:.2}\n.op")
                } else {
                    ".op".to_string()
                }
            }
        }
    }
}

/// Auto-suggest a safe `.tran` timestep (`<= stop / 500`, clamped to `<= 1/(20 * f_max)`).
#[must_use]
pub fn suggest_tran_step(stop_s: f64, highest_signal_freq_hz: Option<f64>) -> f64 {
    let base = (stop_s / 500.0).max(1e-12);
    if let Some(fmax) = highest_signal_freq_hz {
        if fmax > 0.0 && fmax.is_finite() {
            return base.min(1.0 / (20.0 * fmax));
        }
    }
    base
}

/// Waveform shape for non-destructive Virtual Function Generator stimuli.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FunctionGenWaveform {
    Sine,
    Square,
    Triangle,
    Chirp,
    Step,
    Prbs,
}

/// Non-destructive node-level fault switch mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeFaultMode {
    ShortToGnd,
    OpenSeries,
}

/// Non-destructive Virtual Bench overlay (`FR-SIM-05`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VirtualBenchElement {
    /// Virtual `10 pF // 10 MΩ` oscilloscope probe load on a net.
    ScopeProbeLoad { net_name: String },
    /// Virtual jumper wire shorting two nets via `1 mΩ`.
    Jumper { net_a: String, net_b: String },
    /// Non-destructive per-component `OPEN` or `SHORT` fault.
    Fault {
        component: ComponentId,
        mode: FaultMode,
    },
    /// Non-destructive Virtual Function Generator attached to any node without editing `.kicad_sch`.
    VirtualFunctionGen {
        net_name: String,
        waveform: FunctionGenWaveform,
        v_offset: f64,
        v_amp: f64,
        freq_hz: f64,
        #[serde(default)]
        f_stop_hz: Option<f64>,
        #[serde(default)]
        duty: Option<f64>,
        #[serde(default)]
        r_series_ohm: Option<f64>,
    },
    /// Non-destructive Dynamic Step Load current sink for instant regulator load-step testing.
    DynamicStepLoad {
        net_name: String,
        i_low_a: f64,
        i_high_a: f64,
        t_delay_s: f64,
        t_rise_s: f64,
        t_width_s: f64,
        t_period_s: f64,
    },
    /// What a chip that is not simulated draws from one of its supplies.
    ChipLoad(ChipLoad),
    /// Ideal supply that holds a net at a voltage.
    Supply { net_name: String, volts: f64 },
    /// Non-destructive node fault switch (Short-to-GND or Open-Series).
    NodeFaultSwitch {
        net_name: String,
        mode: NodeFaultMode,
    },
}

impl VirtualBenchElement {
    /// Whether it is connected to this net directly.
    fn is_on(&self, net: &str) -> bool {
        match self {
            Self::ScopeProbeLoad { net_name }
            | Self::VirtualFunctionGen { net_name, .. }
            | Self::DynamicStepLoad { net_name, .. }
            | Self::Supply { net_name, .. }
            | Self::NodeFaultSwitch { net_name, .. } => net_name == net,
            Self::Jumper { net_a, net_b } => net_a == net || net_b == net,
            // They come with parts, which have pins on their nets.
            Self::Fault { .. } | Self::ChipLoad(_) => false,
        }
    }
}

/// What the steady supplies do. Sources that change with time by themselves are left alone.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum SupplyCase {
    #[default]
    Steady,
    /// Every supply rises from zero together.
    Rising { rise_s: f64 },
    /// The supply of one net is connected the wrong way round.
    Reversed { net: String },
    /// The supply of one net is plugged in while it is already on, through a metre of cable.
    PluggedIn { net: String },
}

/// Inductance and resistance of a metre of cable with its plug.
const CABLE_H: f64 = 1e-6;
const CABLE_OHM: f64 = 0.1;

/// Rewrite the `V… plus minus dc X` lines that a supply case is about.
fn apply_supply_case(body: &str, case: &SupplyCase, net_map: &HashMap<String, String>) -> String {
    let node = match case {
        SupplyCase::Steady => return body.to_string(),
        SupplyCase::Rising { .. } => None,
        SupplyCase::Reversed { net } | SupplyCase::PluggedIn { net } => net_map.get(net),
    };
    let mut out = String::with_capacity(body.len() + 64);
    let mut inside = false;
    for line in body.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        inside |= words
            .first()
            .is_some_and(|w| w.eq_ignore_ascii_case(".subckt"));
        let volts = match words[..] {
            [name, plus, _, "dc", volts]
                if !inside
                    && name.starts_with(['V', 'v'])
                    && !["V_AM_", "V_REG_", "V_LOOP_"]
                        .iter()
                        .any(|p| name.starts_with(p))
                    && node.map_or(true, |n| n == plus) =>
            {
                parse_engineering_value(volts).ok().map(|v| v.value)
            }
            _ => None,
        };
        inside &= !words
            .first()
            .is_some_and(|w| w.eq_ignore_ascii_case(".ends"));
        let (Some(volts), [name, plus, minus, ..]) = (volts, &words[..]) else {
            out.push_str(line);
            out.push('\n');
            continue;
        };
        let _ = match case {
            SupplyCase::Steady => Ok(()),
            SupplyCase::Rising { rise_s } => {
                writeln!(
                    out,
                    "{name} {plus} {minus} dc 0 PWL(0 0 {rise_s:e} {volts:e})"
                )
            }
            SupplyCase::Reversed { .. } => {
                writeln!(out, "{name} {plus} {minus} dc {:e}", -volts)
            }
            SupplyCase::PluggedIn { .. } => writeln!(
                out,
                "{name} plug_{plus} {minus} dc 0 PWL(0 0 1u 0 1.05u {volts:e})\n\
                 L_PLUG_{plus} plug_{plus} cable_{plus} {CABLE_H:e}\n\
                 R_PLUG_{plus} cable_{plus} {plus} {CABLE_OHM:e}"
            ),
        };
    }
    out
}

/// A capacitor from a net to ground that is not on the schematic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddedCapacitor {
    pub net: String,
    pub farads: f64,
    /// Its series resistance.
    pub ohm: f64,
}

/// Deck generation options (value overrides, virtual bench, parasitics, temperature, rescue options).
#[derive(Debug, Clone, Default)]
pub struct DeckOptions {
    pub value_overrides: HashMap<ComponentId, String>,
    pub virtual_bench: Vec<VirtualBenchElement>,
    /// The copper between the parts, for a simulation of the board and not only of the schematic.
    pub wiring: Option<Arc<Wiring>>,
    pub temp_c: Option<f64>,
    pub gshunt: Option<f64>,
    pub reltol: Option<f64>,
    pub extra_models: Vec<String>,
    /// Libraries that the user opened, besides those that the schematic names.
    pub libraries: Vec<Arc<Library>>,
    pub sanitize_policy: SanitizePolicy,
    /// When true, injects zero-volt SPICE ammeters (`V_AM_<REF>`) in series with the primary
    /// current-carrying pin (Drain/Collector/Anode/Pin 1) of every non-source component so
    /// `libngspice` solves exact Kirchhoff branch currents (`#branch`)!
    pub inject_ammeters: bool,
    /// Optional explicit source reference to receive AC stimulus (`ac 1`) during `.ac` analysis.
    /// When `None`, Probio prefers signal sources (`PULSE`/`SIN`/`AC`/`VIN`) over DC supply rails.
    pub ac_source_ref: Option<String>,
    /// Optional initial node voltages (`net_name -> volts`) emitted as SPICE `.ic v(node)=val`
    /// cards so Live Interactive Bench mode (`FR-SIM-14`) preserves real capacitor charge across tweaks!
    pub initial_node_voltages: HashMap<String, f64>,
    /// Optional initial inductor currents (`RefDes -> amps`) emitted as `ic=val` on `L*` cards.
    pub initial_inductor_currents: HashMap<String, f64>,
    /// Optional absolute simulation time offset (`s`) for continuous rolling live SPICE chunks.
    /// When `> 0`, periodic/time-varying sources (`SIN`, `PULSE`, `PWL`) are phase-shifted so the
    /// waveform continues seamlessly across consecutive `libngspice` runs without resetting to `t=0`.
    pub sim_time_offset_s: f64,
    /// Optional per-MCU Intel HEX firmware overrides (from Desktop "Load .hex/.elf Firmware…" picker).
    pub mcu_firmware_overrides: HashMap<ComponentId, String>,
    /// Optional per-MCU interactive UART0 RX input bytes queued from Probio's Serial Monitor.
    pub mcu_uart_rx: HashMap<ComponentId, String>,
    /// Optional per-MCU `.elf` symbols for live PC function resolution.
    pub mcu_symbols: HashMap<ComponentId, Vec<ElfSymbol>>,
    /// What to note the state of a chip at, with the name of a net.
    pub mcu_watch: HashMap<ComponentId, McuWatch>,
    /// What sensors measure, by the names in `DeviceState::senses`. Others are in `Sim.Params`.
    pub senses: HashMap<ComponentId, BTreeMap<String, f64>>,
    /// Optional interactive 3-pin potentiometer wiper positions (`0.01..=0.99`, `1.0` = toward pin 1).
    pub pot_wipers: HashMap<ComponentId, f64>,
    /// Optional interactive tactile pushbutton / switch states (`true` = CLOSED `10 mΩ`, `false` = OPEN `1 GΩ`).
    pub switch_states: HashMap<ComponentId, bool>,
    /// How the supplies behave, when they are not simply there all the time.
    pub supply_case: SupplyCase,
    /// Capacitors to ground that a proposed change adds.
    pub added_capacitors: Vec<AddedCapacitor>,
    /// Opens a feedback loop at one pin for small-signal analysis (see `small_signal`).
    pub loop_probe: Option<LoopProbe>,
    /// A converter that is averaged instead of ideal, for its loop gain.
    pub converter: Option<(Converter, Corner)>,
}

/// Generated SPICE netlist deck along with warm-worker parameter bindings, ammeter branch map, & net map.
#[derive(Debug, Clone)]
pub struct GeneratedDeck {
    pub spice_deck: String,
    /// Map of component reference -> `.param` identifier (`p_r1`, `p_c1`, ...) for fast `alterparam`.
    pub param_bindings: HashMap<String, String>,
    /// Map of component reference -> exact `libngspice` branch current vector name (`v_am_r1#branch`, `v1#branch`).
    pub ammeter_branches: HashMap<String, String>,
    /// Map of KiCad net name -> normalized SPICE node name.
    pub net_map: HashMap<String, String>,
    /// The chips that run along with the circuit, through its `V_MCU_* external` sources.
    pub chips: Chips,
    /// Source reference -> SPICE element name, for analyses that name their input.
    pub source_elements: HashMap<String, String>,
    /// Resistor reference -> SPICE element name.
    pub resistor_elements: HashMap<String, String>,
    /// Parts that are not simulated as themselves. Show these next to any result.
    pub model_notes: Vec<ModelNote>,
    /// Supply nets named by a power symbol, and where each gets its voltage.
    pub rails: Vec<Rail>,
    /// Something in the circuit changes with time. Without it every voltage is steady.
    pub has_signal: bool,
}

/// A supply net named by a power symbol such as `+5V` or `VCC`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rail {
    pub net: String,
    pub volts: Option<f64>,
    pub from: RailSource,
    /// The part that brings it onto the board.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RailSource {
    /// A source or a regulator on the schematic.
    Schematic,
    /// A supply the user added to the simulation.
    Added,
    /// Probio read the voltage from the name.
    Name,
    /// A USB connector or a module that is plugged in, `Rail::part`.
    Part,
    /// Nothing says what it should be. A part of the circuit may still feed it.
    Unknown,
}

/// One part whose behaviour in the simulation differs from the real part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelNote {
    pub component: ComponentId,
    pub reference: String,
    pub part: String,
    /// True when the part does nothing in the simulation, false when something similar stands in.
    pub left_out: bool,
    pub reason: String,
}

fn add_note(notes: &mut Vec<ModelNote>, comp: &SchematicComponent, left_out: bool, reason: String) {
    // Units of one chip share a reference; one note is enough.
    if notes
        .iter()
        .any(|n| n.reference == comp.reference && n.reason == reason)
    {
        return;
    }
    notes.push(ModelNote {
        component: comp.id,
        reference: comp.reference.clone(),
        part: comp.value.clone(),
        left_out,
        reason,
    });
}

fn is_averaged(opts: &DeckOptions, comp: &SchematicComponent) -> bool {
    (opts.converter.as_ref()).is_some_and(|(c, _)| c.reference == comp.reference)
}

/// Keep a part's nets from floating without letting it affect the circuit.
fn write_left_out(body: &mut String, safe_ref: &str, nodes: &[String]) {
    for (i, n) in nodes.iter().enumerate().filter(|(_, n)| *n != "0") {
        let _ = writeln!(body, "R_STUB_{safe_ref}_{i} {n} 0 10Meg");
    }
}

/// A model whose every pin has a path to ground, as weak as `gshunt`. The inputs of most are only
/// read, and one that is left open on the board would keep the whole circuit from being solved.
fn with_leaky_pins(card: &str, siemens: f64) -> String {
    let Some((head, rest)) = card.split_once('\n') else {
        return card.to_string();
    };
    let mut words = head.split_whitespace();
    if !words
        .next()
        .is_some_and(|w| w.eq_ignore_ascii_case(".subckt"))
    {
        return card.to_string();
    }
    let mut out = format!("{head}\n");
    let pins = words
        .skip(1)
        .take_while(|w| !w.contains('=') && !w.eq_ignore_ascii_case("params:"));
    for (i, pin) in pins.enumerate() {
        let _ = writeln!(out, "G_leak{i} {pin} 0 {pin} 0 {siemens:e}");
    }
    out + rest
}

/// The nodes in the `v(a,b)` of an expression.
fn voltages_read(line: &str) -> impl Iterator<Item = &str> {
    line.match_indices("v(")
        .filter(|(at, _)| !line[..*at].ends_with(|c: char| c.is_ascii_alphanumeric()))
        .filter_map(|(at, _)| line[at + 2..].split(')').next())
        .flat_map(|inside| inside.split(','))
        .map(str::trim)
}

/// A path to ground for each group of nets that only capacitors tie to the rest of the circuit.
///
/// ngspice leaves `gshunt` out of its first try at the operating point, so such a group made that
/// try fail every time and left the result to fallbacks that may never end. Only these groups get
/// one: no direct current flows into them, so it changes nothing, while on a net that a part feeds
/// (a supply pin without a supply) it would turn a missing connection into a gigavolt "result".
/// A `G` element, unlike a resistor, adds no noise.
fn leaks_for_floating_nets(elements: &str, siemens: f64) -> String {
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut index: BTreeMap<&str, usize> = BTreeMap::from([("0", 0)]);
    let mut parent = vec![0];
    let mut in_subckt = false;
    for line in elements.lines() {
        let mut words = line.split_whitespace();
        let Some(name) = words.next() else { continue };
        let words: Vec<&str> = words.collect();
        match name.to_ascii_lowercase().as_str() {
            ".subckt" => in_subckt = true,
            ".ends" => in_subckt = false,
            _ => {}
        }
        if in_subckt {
            continue;
        }
        // Which nodes the element has, and which of them direct current can pass between.
        let (nodes, tied): (usize, &[usize]) = match name.as_bytes()[0].to_ascii_uppercase() {
            b'C' => (2, &[]),
            b'R' | b'L' | b'V' | b'I' | b'D' => (2, &[0, 1]),
            b'B' => {
                // The voltages it reads load nothing: the open input of a spare gate.
                for net in voltages_read(line) {
                    let next = parent.len();
                    if *index.entry(net).or_insert(next) == next {
                        parent.push(next);
                    }
                }
                (2, &[0, 1])
            }
            b'Q' | b'J' => (3, &[0, 1, 2]),
            b'M' => (4, &[0, 2, 3]),
            b'.' | b'*' | b'K' => continue,
            // Anything else may hold a path to ground of its own, so it counts as one.
            _ => {
                for word in &words {
                    let next = parent.len();
                    let i = *index.entry(word).or_insert(next);
                    if i == next {
                        parent.push(0);
                    } else {
                        let r = root(&mut parent, i);
                        parent[r] = 0;
                    }
                }
                continue;
            }
        };
        let mut ids = Vec::with_capacity(nodes);
        for word in words.iter().take(nodes) {
            let next = parent.len();
            let i = *index.entry(word).or_insert(next);
            if i == next {
                parent.push(next);
            }
            ids.push(i);
        }
        for pair in tied.windows(2) {
            if let (Some(&a), Some(&b)) = (ids.get(pair[0]), ids.get(pair[1])) {
                let (a, b) = (root(&mut parent, a), root(&mut parent, b));
                // Ground is number 0, and the lower number stays the root.
                parent[a.max(b)] = a.min(b);
            }
        }
    }
    let mut done = BTreeSet::from([0]);
    let mut out = String::new();
    for (net, i) in index {
        if done.insert(root(&mut parent, i)) {
            let _ = writeln!(out, "G_LEAK_{net} {net} 0 {net} 0 {siemens:e}");
        }
    }
    out
}

/// `3.25 V`, without digits that mean nothing.
fn format_volts(v: f64) -> String {
    let text = format!("{v:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    format!("{text} V")
}

/// The SPICE node of every net. ngspice ignores case, so `SDA` and `sda` need different ones.
pub(crate) fn node_names(doc: &SchematicDocument) -> HashMap<String, String> {
    let mut taken = HashSet::new();
    let mut out = HashMap::new();
    for net in &doc.nets {
        if out.contains_key(&net.name) {
            continue;
        }
        let plain = sanitize_node_name(&net.name);
        let mut node = if net.is_ground {
            "0".to_string()
        } else {
            plain.clone()
        };
        let mut n = 2;
        while !net.is_ground && !taken.insert(node.to_ascii_lowercase()) {
            node = format!("{plain}_{n}");
            n += 1;
        }
        out.insert(net.name.clone(), node);
    }
    out
}

/// Give voltages the names their nets have in KiCad. ngspice only knows its own: `_pos_3v3`.
pub fn name_traces(doc: &SchematicDocument, plot: &mut PlotData) {
    let nets: HashMap<String, String> = node_names(doc)
        .into_iter()
        .map(|(net, node)| (node.to_ascii_lowercase(), net))
        .collect();
    for trace in &mut plot.traces {
        if let Some(net) = nets.get(&trace.name.to_ascii_lowercase()) {
            trace.name.clone_from(net);
        }
    }
}

/// Generate a sanitized, ready-to-run SPICE deck from a parsed KiCad `SchematicDocument`.
pub fn build_spice_deck(
    doc: &SchematicDocument,
    analysis: &AnalysisConfig,
    opts: &DeckOptions,
) -> Result<GeneratedDeck, DeckError> {
    let net_map = node_names(doc);
    let has_ground = doc.nets.iter().any(|n| n.is_ground);
    if !has_ground && !doc.nets.is_empty() {
        return Err(DeckError::MissingGround);
    }

    let mut faults: HashMap<ComponentId, FaultMode> = HashMap::new();
    for vb in &opts.virtual_bench {
        if let VirtualBenchElement::Fault { component, mode } = vb {
            faults.insert(*component, *mode);
        }
    }

    let mut deck = String::from("* Probio Generated SPICE Deck\n");
    if let Some(t) = opts.temp_c {
        let _ = writeln!(deck, ".temp {t:.2}");
    }
    let leak = opts.gshunt.unwrap_or(DEFAULT_GSHUNT_S);
    let _ = write!(deck, ".options gshunt={leak:e}");
    if let Some(r) = opts.reltol {
        let _ = write!(deck, " reltol={r:e}");
    }
    deck.push('\n');

    let mut param_bindings: HashMap<String, String> = HashMap::new();
    let mut ammeter_branches: HashMap<String, String> = HashMap::new();
    let mut mcu_specs: Vec<McuRunSpec> = Vec::new();
    let mut devices: Vec<DeviceSpec> = Vec::new();
    let mut model_notes: Vec<ModelNote> = Vec::new();
    let mut source_elements: HashMap<String, String> = HashMap::new();
    let mut resistor_elements: HashMap<String, String> = HashMap::new();
    let probe_pin = opts.loop_probe.as_ref().and_then(|probe| {
        let comp = doc.components.iter().find(|c| c.id == probe.component)?;
        comp.pins.iter().copied().find(|pid| {
            doc.pins
                .get(pid.0 as usize)
                .is_some_and(|p| p.number == probe.pin)
        })
    });
    let mut models_needed: BTreeSet<String> = BTreeSet::new();
    let mut includes_needed: BTreeSet<String> = BTreeSet::new();
    let mut param_lines = String::new();
    let mut body_lines = String::new();
    let is_ac_analysis = matches!(
        analysis,
        AnalysisConfig::AcSmallSignal { .. } | AnalysisConfig::Noise { .. }
    ) && opts.loop_probe.is_none();
    // With a loop probe or a noise input, any other AC source would add to the answer.
    let single_stimulus =
        opts.loop_probe.is_some() || matches!(analysis, AnalysisConfig::Noise { .. });

    // Collect model/subcircuit names explicitly supplied in schematic text directives or `extra_models`
    let mut on_sheet = OnSheet::default();
    for block in doc.spice_directives.iter().chain(opts.extra_models.iter()) {
        for line in block.lines() {
            let trimmed = line.trim();
            let low = trimmed.to_ascii_lowercase();
            if low.starts_with(".model ") || low.starts_with(".subckt ") {
                if let Some(mname) = trimmed.split_whitespace().nth(1) {
                    on_sheet.models.insert(mname.to_ascii_uppercase());
                }
            } else if let Some(set) = low.strip_prefix(".param ") {
                on_sheet.params.extend(crate::vendor::params_set(set));
            }
        }
    }

    // Choose the single best AC excitation source cleanly (user-specified > explicit AC > signal source > VIN > first source)
    let chosen_ac_source: Option<ComponentId> = if is_ac_analysis {
        choose_ac_excitation_source(doc, opts)?
    } else {
        None
    };

    // Track nets already driven by an explicit schematic voltage source
    let mut driven_power_nets: BTreeSet<String> = BTreeSet::new();
    for comp in &doc.components {
        if ComponentClass::classify(comp) == ComponentClass::Source {
            let nodes = component_pin_nodes(doc, comp, &net_map, None);
            for n in nodes {
                if n != "0" {
                    driven_power_nets.insert(n);
                }
            }
        }
    }

    let held: HashSet<NetId> = doc
        .nets
        .iter()
        .filter(|n| {
            net_map
                .get(&n.name)
                .is_some_and(|sp| driven_power_nets.contains(sp))
                || opts.virtual_bench.iter().any(|vb| match vb {
                    VirtualBenchElement::Supply { net_name, .. }
                    | VirtualBenchElement::VirtualFunctionGen { net_name, .. } => {
                        *net_name == n.name
                    }
                    _ => false,
                })
        })
        .map(|n| n.id)
        .collect();
    // Power that comes onto the board through a part, unless something else already gives it.
    let supplies = named_supplies(doc);
    let named: HashSet<NetId> = supplies
        .iter()
        .filter(|(_, volts)| volts.is_some())
        .map(|(net, _)| *net)
        .collect();
    let mut outside = parts::fed_from_outside(doc);
    outside.retain(|(net, ..)| !held.contains(net) && !named.contains(net));
    let mut held = held;
    held.extend(outside.iter().map(|(net, ..)| *net));
    let regulators = plan_regulators(doc, &opts.value_overrides, &held, |comp| {
        resolve_model(
            comp,
            ComponentClass::Regulator,
            &on_sheet,
            opts,
            &mut BTreeSet::new(),
            &mut BTreeSet::new(),
        )
        .is_ok_and(|m| m.name.is_ok())
    });
    // On a board, a ceramic at a supply has what its voltage, temperature and age leave of it.
    let built: HashMap<String, f64> = opts
        .wiring
        .as_ref()
        .map(|_| as_built(doc, &opts.value_overrides))
        .unwrap_or_default()
        .into_iter()
        .map(|c| (c.part, c.farads / c.nominal_f))
        .collect();
    // Written last, once every resistor has its `.param`.
    let mut designed: Vec<(&SchematicComponent, String)> = Vec::new();

    // Chips of several units whose model holds all of them.
    let mut whole_parts: BTreeSet<String> = BTreeSet::new();
    let mut used_elem_refs: BTreeSet<String> = BTreeSet::new();
    let names = &net_map;
    for comp in &doc.components {
        // On a board, a part meets each net at a place of its own.
        let net_map = match opts.wiring.as_ref().map(|w| w.nodes_of(&comp.part)) {
            Some(own) if !own.is_empty() => {
                let mut map = names.clone();
                map.extend(
                    own.into_iter()
                        .map(|(n, at)| (n.to_string(), at.to_string())),
                );
                Cow::Owned(map)
            }
            _ => Cow::Borrowed(names),
        };
        let class = ComponentClass::classify(comp);
        if class == ComponentClass::DnpMechanical {
            if comp.lib_id.to_ascii_uppercase().contains("CRYSTAL") && !comp.exclude_from_sim {
                let reason = "crystals are not simulated".to_string();
                add_note(&mut model_notes, comp, true, reason);
            }
            continue;
        }
        // Skip pure power-only units of multi-unit OpAmp/Comparator symbols (their V+/V- pins
        // are already merged into every active unit via `merge_opamp_5_nodes`!).
        if matches!(class, ComponentClass::OpAmp | ComponentClass::Comparator)
            && !comp.pins.is_empty()
            && comp.pins.iter().all(|pid| {
                doc.pins.get(pid.0 as usize).is_some_and(|p| {
                    matches!(
                        p.name.trim().to_ascii_uppercase().as_str(),
                        "V+" | "V-" | "VCC" | "VEE" | "VDD" | "VSS" | "VS+" | "VS-" | "GND"
                    )
                })
            })
        {
            continue;
        }
        let fault = faults.get(&comp.id).copied().unwrap_or(FaultMode::Normal);
        let mut nodes = component_pin_nodes(doc, comp, &net_map, probe_pin);
        if nodes.len() < 2 {
            continue;
        }

        let edited = opts.value_overrides.get(&comp.id);
        let raw_val = edited
            .cloned()
            .or_else(|| value_in_params(comp))
            .unwrap_or_else(|| comp.value.clone());
        let safe_val = sanitize_spice_token(&raw_val)?;
        let base_ref = sanitize_node_name(&comp.reference);
        let safe_ref = if used_elem_refs.insert(base_ref.to_ascii_lowercase()) {
            base_ref
        } else {
            let mut candidate = format!("{base_ref}_u{}", comp.unit);
            let mut salt = 2_u32;
            while !used_elem_refs.insert(candidate.to_ascii_lowercase()) {
                candidate = format!("{base_ref}_u{}_{salt}", comp.unit);
                salt += 1;
            }
            candidate
        };
        let ratings = harvest_ratings(comp);

        match fault {
            FaultMode::Open => {
                // Non-destructive OPEN fault: 1 TOhm resistor across first two terminals keeps matrix non-singular
                let _ = writeln!(
                    body_lines,
                    "R_OPEN_{safe_ref} {} {} 1e12",
                    nodes[0], nodes[1]
                );
                continue;
            }
            FaultMode::Short => {
                let _ = writeln!(
                    body_lines,
                    "R_SHORT_{safe_ref} {} {} 1e-4",
                    nodes[0], nodes[1]
                );
                continue;
            }
            FaultMode::Normal => {}
        }

        let set = opts.senses.get(&comp.id);
        if let Some(placed) = parts::device(doc, comp, &net_map, &safe_ref, set) {
            body_lines.push_str(&placed.text);
            if !placed.note.is_empty() {
                add_note(&mut model_notes, comp, false, placed.note.to_string());
            }
            devices.extend(placed.spec);
            continue;
        }
        if let Some(placed) = parts::place(doc, comp, &net_map, &safe_ref) {
            body_lines.push_str(&placed.text);
            models_needed.extend(placed.models);
            if let Some(source) = placed.ammeter {
                ammeter_branches.insert(
                    comp.reference.clone(),
                    format!("{}#branch", source.to_ascii_lowercase()),
                );
            }
            if let Some(note) = placed.note {
                add_note(&mut model_notes, comp, false, note);
            }
            continue;
        }
        let several = match class {
            ComponentClass::Resistor => {
                parts::resistor_pairs(comp, &parts::pins(doc, comp, &net_map))
            }
            _ => None,
        };

        // Preserve pre-ammeter electrical node names for capacitor `ic=` state continuity
        let orig_nodes = nodes.clone();

        // Inject exact 0V Kirchhoff SPICE ammeter in series with resolved primary terminal (`nodes[0]`,
        // which is guaranteed to be Drain for MOSFET, Collector for BJT, Anode for Diode, Pin 1 for Passives!)
        if opts.inject_ammeters
            && several.is_none()
            && !matches!(
                class,
                ComponentClass::Source
                    | ComponentClass::Transformer
                    | ComponentClass::Mcu
                    | ComponentClass::Switch
            )
        {
            let am_name = format!("V_AM_{safe_ref}");
            let am_node = format!("am_{safe_ref}");
            let _ = writeln!(body_lines, "{am_name} {} {am_node} dc 0", nodes[0]);
            ammeter_branches.insert(
                comp.reference.clone(),
                format!("{}#branch", am_name.to_ascii_lowercase()),
            );
            nodes[0] = am_node;
        }

        match class {
            ComponentClass::Resistor | ComponentClass::Capacitor | ComponentClass::Inductor => {
                let prefix = match class {
                    ComponentClass::Capacitor => 'C',
                    ComponentClass::Inductor => 'L',
                    _ => 'R',
                };
                let elem_name = ensure_prefix(&safe_ref, prefix);
                let bead = (class == ComponentClass::Inductor)
                    .then(|| bead_ohms(comp, &raw_val))
                    .flatten();
                let parsed =
                    match parse_kicad_component_value(&safe_val, class == ComponentClass::Resistor)
                    {
                        _ if bead.is_some() => probio_core::value::ParsedValue {
                            value: bead.unwrap_or_default(),
                            unit: Some(probio_core::Unit::Ohm),
                            spice_milli_mega_hazard: false,
                            suggested_fix: None,
                            source_formula: None,
                        },
                        Ok(p) => p,
                        Err(e) => {
                            // Real-world PCB schematics often place ferrite beads (`FB*`, `BLM*`),
                            // jumpers (`0R`, `SOLDERJUMPER`), or manufacturer part codes on `L`/`R`/`C`
                            // symbols without an explicit numeric prefix; emit realistic physical defaults
                            // rather than aborting netlisting of the entire board!
                            let v_up = safe_val.to_ascii_uppercase();
                            let l_up = comp.lib_id.to_ascii_uppercase();
                            if class == ComponentClass::Inductor
                                && (v_up.contains("FB")
                                    || v_up.contains("FERRITE")
                                    || v_up.contains("BLM")
                                    || l_up.contains("FERRITE")
                                    || safe_ref.to_ascii_uppercase().starts_with("FB"))
                            {
                                let reason = "no value given; assumed 1 µH".to_string();
                                add_note(&mut model_notes, comp, false, reason);
                                probio_core::value::ParsedValue {
                                    value: 1.0e-6,
                                    unit: Some(probio_core::Unit::Henry),
                                    spice_milli_mega_hazard: false,
                                    suggested_fix: None,
                                    source_formula: None,
                                }
                            } else if v_up.contains("DNP")
                                || v_up.contains("NA(")
                                || v_up.contains("NC")
                                || v_up.contains("NM")
                                || v_up.contains("OPEN")
                            {
                                continue;
                            } else if v_up.contains("SHORT")
                                || v_up.contains("JUMPER")
                                || v_up == "0"
                            {
                                probio_core::value::ParsedValue {
                                    value: 1e-3,
                                    unit: Some(probio_core::Unit::Ohm),
                                    spice_milli_mega_hazard: false,
                                    suggested_fix: None,
                                    source_formula: None,
                                }
                            } else if class == ComponentClass::Resistor
                                && (comp.lib_id.to_ascii_uppercase().contains("POT")
                                    || comp.reference.to_ascii_uppercase().starts_with("RV"))
                            {
                                // Functional pot labels (e.g. "Bass", "Volume", "Gain") -> default 10k pot
                                let reason = "no resistance given; assumed 10 kΩ".to_string();
                                add_note(&mut model_notes, comp, false, reason);
                                probio_core::value::ParsedValue {
                                    value: 10_000.0,
                                    unit: Some(probio_core::Unit::Ohm),
                                    spice_milli_mega_hazard: false,
                                    suggested_fix: None,
                                    source_formula: None,
                                }
                            } else if edited.is_some() {
                                return Err(DeckError::InvalidComponentValue {
                                    reference: comp.reference.clone(),
                                    value: safe_val.clone(),
                                    reason: e.to_string(),
                                });
                            } else if class == ComponentClass::Resistor
                                && ["PHOTO", "LDR", "THERMISTOR", "NTC", "PTC"]
                                    .iter()
                                    .any(|k| l_up.contains(k) || v_up.contains(k))
                            {
                                let reason =
                                    "no resistance given; assumed 10 kΩ, whatever it senses"
                                        .to_string();
                                add_note(&mut model_notes, comp, false, reason);
                                probio_core::value::ParsedValue {
                                    value: 10_000.0,
                                    unit: Some(probio_core::Unit::Ohm),
                                    spice_milli_mega_hazard: false,
                                    suggested_fix: None,
                                    source_formula: None,
                                }
                            } else {
                                // One part without a value must not keep the rest of the board
                                // from being simulated.
                                write_left_out(&mut body_lines, &safe_ref, &orig_nodes);
                                let reason = if comp.value.trim().is_empty() {
                                    "it has no value".to_string()
                                } else {
                                    format!("can't read a value from `{}`", comp.value.trim())
                                };
                                add_note(&mut model_notes, comp, true, reason);
                                continue;
                            }
                        }
                    };
                let num_val = if parsed.value <= 0.0 && class == ComponentClass::Resistor {
                    1e-3 // 0 Ohm jumper resistor -> 1 mOhm for non-singular SPICE matrix
                } else {
                    parsed.value.max(1e-15)
                };
                let p_name = format!("p_{}", safe_ref.to_ascii_lowercase());
                let _ = writeln!(param_lines, ".param {p_name} = {num_val:e}");
                param_bindings.insert(comp.reference.clone(), p_name.clone());

                if let Some(pairs) = &several {
                    let pins = parts::pins(doc, comp, &net_map);
                    for (k, &(a, b)) in pairs.iter().enumerate() {
                        let _ = writeln!(
                            body_lines,
                            "{elem_name}_{k} {} {} {{{p_name}}}",
                            pins[a].node, pins[b].node
                        );
                    }
                    continue;
                }

                // Real 3-terminal KiCad Potentiometer (`Device:R_Potentiometer`, `RV*`): split into
                // `R_TOP` (pin 1 -> wiper pin 2) and `R_BOT` (wiper pin 2 -> pin 3) using `Sim.Wiper` / live slider!
                let is_pot = class == ComponentClass::Resistor
                    && nodes.len() >= 3
                    && (comp.lib_id.to_ascii_uppercase().contains("POT")
                        || comp.reference.to_ascii_uppercase().starts_with("RV"));
                if is_pot {
                    let wiper = opts
                        .pot_wipers
                        .get(&comp.id)
                        .copied()
                        .or_else(|| {
                            sim_params(comp.prop("Sim.Params").unwrap_or(""))
                                .iter()
                                .find(|(k, _)| k == "pos")
                                .and_then(|(_, v)| v.parse::<f64>().ok())
                                .map(|pos| 1.0 - pos)
                        })
                        .or_else(|| {
                            comp.prop("Sim.Wiper").and_then(|s| {
                                let clean = s.trim().trim_end_matches('%');
                                let v = clean.parse::<f64>().ok()?;
                                Some(if s.contains('%') || v > 1.0 {
                                    v / 100.0
                                } else {
                                    v
                                })
                            })
                        })
                        .unwrap_or(0.5)
                        .clamp(0.01, 0.99);
                    let r_top = (num_val * (1.0 - wiper)).max(1e-3);
                    let r_bot = (num_val * wiper).max(1e-3);
                    let _ = writeln!(
                        body_lines,
                        "R_{safe_ref}_TOP {} {} {r_top:e}",
                        nodes[0], nodes[1]
                    );
                    let _ = writeln!(
                        body_lines,
                        "R_{safe_ref}_BOT {} {} {r_bot:e}",
                        nodes[1], nodes[2]
                    );
                    continue;
                }

                // A coil that has the bead's impedance at 100 MHz, and the loss that keeps it from
                // ringing.
                let amount = if bead.is_some() {
                    let _ = writeln!(
                        body_lines,
                        "R_BEAD_{safe_ref} {} {} {{{p_name}}}",
                        nodes[0], nodes[1]
                    );
                    format!("{{{p_name}/6.283185e8}}")
                } else {
                    format!("{{{p_name}}}")
                };
                let averaged = opts
                    .converter
                    .as_ref()
                    .filter(|_| class == ComponentClass::Capacitor)
                    .and_then(|(converter, corner)| converter.capacitor(doc, comp, *corner));
                let share = averaged.map(|(share, _)| share).or_else(|| {
                    let is_capacitor = class == ComponentClass::Capacitor;
                    built.get(&comp.part).copied().filter(|_| is_capacitor)
                });
                let amount = share.map_or(amount, |share| format!("{{{p_name}*{share:e}}}"));

                // Explicit Sim.Params ESR / DCR / Rser parasitic expansion (`FR-KICAD-07`)
                let series_r = match class {
                    ComponentClass::Capacitor => (averaged.map(|(_, ohm)| ohm))
                        .or(ratings.esr_ohm)
                        .or(ratings.rser_ohm)
                        .filter(|&r| r > 0.0)
                        .or(opts.wiring.is_some().then_some(LEAST_ESR_OHM)),
                    ComponentClass::Inductor => ratings.dcr_ohm.or(ratings.rser_ohm),
                    _ => None,
                };
                if class == ComponentClass::Resistor {
                    resistor_elements.insert(comp.reference.clone(), elem_name.clone());
                }
                let ic_suffix = if class == ComponentClass::Inductor {
                    opts.initial_inductor_currents
                        .get(&comp.reference)
                        .copied()
                        .filter(|v| v.is_finite())
                        .map_or_else(String::new, |ic| format!(" ic={ic:e}"))
                } else if class == ComponentClass::Capacitor
                    && !opts.initial_node_voltages.is_empty()
                {
                    let lookup_v = |sp_node: &str| -> Option<f64> {
                        if sp_node == "0" {
                            return Some(0.0);
                        }
                        opts.initial_node_voltages
                            .iter()
                            .find(|(k, _)| {
                                let mapped = net_map
                                    .get(*k)
                                    .cloned()
                                    .unwrap_or_else(|| sanitize_node_name(k));
                                mapped.eq_ignore_ascii_case(sp_node)
                            })
                            .map(|(_, &v)| v)
                            .filter(|v| v.is_finite())
                    };
                    match (lookup_v(&orig_nodes[0]), lookup_v(&orig_nodes[1])) {
                        (Some(v0), Some(v1)) => format!(" ic={:e}", v0 - v1),
                        _ => String::new(),
                    }
                } else {
                    String::new()
                };
                if let Some(r_ser) = series_r.filter(|&r| r > 0.0) {
                    let mid = format!("int_{safe_ref}_ser");
                    let _ = writeln!(
                        body_lines,
                        "{elem_name} {} {mid} {amount}{ic_suffix}",
                        nodes[0]
                    );
                    let _ = writeln!(body_lines, "R_SER_{safe_ref} {mid} {} {r_ser:e}", nodes[1]);
                } else {
                    let _ = writeln!(
                        body_lines,
                        "{elem_name} {} {} {amount}{ic_suffix}",
                        nodes[0], nodes[1]
                    );
                }
            }
            ComponentClass::Source => {
                let is_curr = comp.reference.to_ascii_uppercase().starts_with('I')
                    || comp.lib_id.to_ascii_uppercase().contains("ISOURCE")
                    || comp.prop("Sim.Device").is_some_and(|d| {
                        d.eq_ignore_ascii_case("ISOURCE") || d.eq_ignore_ascii_case("I")
                    });
                let is_curr = is_curr && !is_battery(comp);
                let elem = ensure_prefix(&safe_ref, if is_curr { 'I' } else { 'V' });
                if !is_curr {
                    ammeter_branches.insert(
                        comp.reference.clone(),
                        format!("{}#branch", elem.to_ascii_lowercase()),
                    );
                }
                let is_ac_source = chosen_ac_source == Some(comp.id);
                let mut spec = if edited.is_some() {
                    build_source_spec(&safe_val, "", None, is_ac_source)
                } else if let (true, Some(v)) = (is_battery(comp), battery_volts(comp)) {
                    format!("dc {v}")
                } else if let Some(settings) = source_settings(comp) {
                    sanitize_spice_token(&kicad_source_spec(&settings, is_ac_source))?
                } else {
                    build_source_spec(
                        &safe_val,
                        comp.prop("Sim.Params").unwrap_or(""),
                        comp.prop("Sim.Type"),
                        is_ac_source,
                    )
                };
                source_elements.insert(comp.reference.clone(), elem.clone());
                if single_stimulus && chosen_ac_source != Some(comp.id) {
                    spec = strip_source_ac_stimulus(&spec);
                }
                if opts.sim_time_offset_s > 0.0 && opts.sim_time_offset_s.is_finite() {
                    if let AnalysisConfig::Transient { stop_s, .. } = analysis {
                        spec = shift_source_spec_for_time_offset(
                            &spec,
                            opts.sim_time_offset_s,
                            *stop_s,
                        );
                    }
                }
                let _ = writeln!(body_lines, "{elem} {} {} {spec}", nodes[0], nodes[1]);
            }
            ComponentClass::Diode
            | ComponentClass::Zener
            | ComponentClass::Led
            | ComponentClass::Bjt
            | ComponentClass::Mosfet
            | ComponentClass::Jfet
            | ComponentClass::OpAmp
            | ComponentClass::Comparator
            | ComponentClass::Regulator
            | ComponentClass::Subcircuit => {
                match kicad_device(comp, &nodes, &safe_ref, &net_map, &mut models_needed)? {
                    KicadDevice::Line(line) => {
                        body_lines.push_str(&line);
                        body_lines.push('\n');
                        continue;
                    }
                    KicadDevice::NotDescribed => {}
                }
                if let Some(output) = regulators.unpowered.get(&comp.id) {
                    write_left_out(&mut body_lines, &safe_ref, &nodes);
                    let mut reason = "nothing feeds its input".to_string();
                    if let Some(net) = output.and_then(|n| doc.nets.get(n.0 as usize)) {
                        let _ = write!(reason, ", so {} is held at its named voltage", net.name);
                    }
                    add_note(&mut model_notes, comp, true, reason);
                    continue;
                }
                if let Some(design) = regulators.designs.get(&comp.id) {
                    if is_averaged(opts, comp) {
                        // The amplifier's own output is too weak for the resistors of the others.
                        designed.push((comp, safe_ref));
                        continue;
                    }
                    write_left_out(&mut body_lines, &safe_ref, &nodes);
                    designed.push((comp, safe_ref));
                    let set_by = if design.is_fixed() {
                        String::new()
                    } else {
                        format!(", set by {} and {}", design.upper.0, design.lower.0)
                    };
                    let reason = format!(
                        "simulated as an ideal {} regulator{set_by}. Its switching and enable pin are not",
                        format_volts(design.volts()),
                    );
                    add_note(&mut model_notes, comp, false, reason);
                    continue;
                }
                let resolved = resolve_model(
                    comp,
                    class,
                    &on_sheet,
                    opts,
                    &mut models_needed,
                    &mut includes_needed,
                )?;
                if let Some(reason) = resolved.stand_in {
                    add_note(&mut model_notes, comp, false, reason);
                }
                let library = resolved.library;
                let placed = resolved.name.and_then(|model| {
                    if let Some(found) = library {
                        match library_card(
                            doc,
                            comp,
                            class,
                            &net_map,
                            &safe_ref,
                            &found,
                            probe_pin,
                            &mut whole_parts,
                        )? {
                            LibraryCard::Call { card, note } => {
                                if let Some(note) = note {
                                    add_note(&mut model_notes, comp, false, note);
                                }
                                return Ok(card);
                            }
                            LibraryCard::Device => {}
                        }
                    }
                    device_card(
                        doc,
                        comp,
                        class,
                        &net_map,
                        &nodes,
                        &safe_ref,
                        &model,
                        resolved.pins,
                        probe_pin,
                    )
                });
                match placed {
                    Ok(card) => {
                        body_lines.push_str(&card);
                        body_lines.push('\n');
                        if class.is_diode() && comp.pins.len() > 2 {
                            let reason = "only the first of its diodes is simulated".to_string();
                            add_note(&mut model_notes, comp, false, reason);
                        }
                    }
                    Err(reason) => {
                        let _ = writeln!(
                            body_lines,
                            "* {} ({}) left out: {reason}",
                            comp.reference, safe_val
                        );
                        write_left_out(&mut body_lines, &safe_ref, &nodes);
                        add_note(&mut model_notes, comp, true, reason);
                    }
                }
            }
            ComponentClass::Switch => {
                // What the user set in the app first, then `Sim.Params` or the value.
                let stated = comp
                    .prop("Sim.Params")
                    .unwrap_or(&safe_val)
                    .to_ascii_lowercase();
                let drawn = comp.lib_id.contains("Bridged") || comp.lib_id.contains("Jumper_NC");
                let is_closed = opts
                    .switch_states
                    .get(&comp.id)
                    .copied()
                    .unwrap_or_else(|| {
                        drawn
                            || stated.contains("closed")
                            || stated.contains("state=1")
                            || stated
                                .split(|c: char| !c.is_alphanumeric())
                                .any(|w| w == "on")
                    });
                let pins = parts::pins(doc, comp, &net_map);
                let (on, off) = parts::switch_pairs(comp, &pins);
                let first = safe_ref.clone();
                for (k, (pairs, closed)) in [(on, is_closed), (off, !is_closed)]
                    .into_iter()
                    .flat_map(|(pairs, closed)| pairs.into_iter().map(move |p| (p, closed)))
                    .enumerate()
                {
                    let r_sw = if closed { "1e-2" } else { "1e9" };
                    let (a, b) = (&pins[pairs.0].node, &pins[pairs.1].node);
                    if k == 0 && opts.inject_ammeters {
                        let _ = writeln!(body_lines, "V_AM_{first} {a} am_{first} dc 0");
                        let _ = writeln!(body_lines, "R_SW_{first} am_{first} {b} {r_sw}");
                        ammeter_branches.insert(
                            comp.reference.clone(),
                            format!("v_am_{}#branch", first.to_ascii_lowercase()),
                        );
                    } else if k == 0 {
                        let _ = writeln!(body_lines, "R_SW_{first} {a} {b} {r_sw}");
                    } else {
                        let _ = writeln!(body_lines, "R_SW_{first}_{k} {a} {b} {r_sw}");
                    }
                }
            }
            ComponentClass::Transformer => {
                // Real magnetically coupled transformer (`L_PRI`, `L_SEC`, `K_XFMR`) when >= 4 pins!
                let l_pri = parse_kicad_component_value(&safe_val, false)
                    .map_or(1e-3, |p| p.value.max(1e-9));
                let turns_ratio = comp
                    .prop("Sim.Params")
                    .and_then(|s| {
                        s.split_whitespace().find_map(|tok| {
                            let (k, v) = tok.split_once('=')?;
                            if k.eq_ignore_ascii_case("ratio") || k.eq_ignore_ascii_case("n") {
                                v.parse::<f64>().ok()
                            } else {
                                None
                            }
                        })
                    })
                    .unwrap_or(1.0);
                let l_sec = l_pri * turns_ratio * turns_ratio;
                let _ = writeln!(
                    body_lines,
                    "L_{safe_ref}_PRI {} {} {l_pri:e}",
                    nodes[0], nodes[1]
                );
                if nodes.len() >= 4 {
                    let _ = writeln!(
                        body_lines,
                        "L_{safe_ref}_SEC {} {} {l_sec:e}",
                        nodes[2], nodes[3]
                    );
                    let _ = writeln!(
                        body_lines,
                        "K_{safe_ref} L_{safe_ref}_PRI L_{safe_ref}_SEC 0.995"
                    );
                }
            }
            ComponentClass::Mcu => {
                let Some(variant) = mcu_variant(comp) else {
                    let reason = "Probio can't run programs for this chip, so its pins do nothing";
                    add_note(&mut model_notes, comp, true, reason.to_string());
                    continue;
                };
                let clock_hz = comp
                    .prop("Sim.Clock")
                    .and_then(|s| parse_engineering_value(s).ok().map(|p| p.value))
                    .or_else(|| {
                        // Auto-detect sibling KiCad quartz crystal (`Y1 = 16MHz`, `Device:Crystal`)!
                        doc.components.iter().find_map(|c| {
                            let up_lib = c.lib_id.to_ascii_uppercase();
                            let up_ref = c.reference.to_ascii_uppercase();
                            if up_ref.starts_with('Y') || up_lib.contains("CRYSTAL") {
                                let clean = c
                                    .value
                                    .replace("MHz", "Meg")
                                    .replace("MHZ", "Meg")
                                    .replace("kHz", "k")
                                    .replace("Hz", "");
                                parse_engineering_value(&clean)
                                    .ok()
                                    .map(|p| p.value)
                                    .filter(|&f| (1e5..=64e6).contains(&f))
                            } else {
                                None
                            }
                        })
                    })
                    .filter(|&f| f > 1e3 && f <= 64e6);
                let f_cpu_hz = clock_hz.unwrap_or_else(|| variant.default_clock_hz());

                let sim_firmware = comp
                    .prop("Sim.Firmware")
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let mut symbols = opts.mcu_symbols.get(&comp.id).cloned().unwrap_or_default();
                let loaded = match (opts.mcu_firmware_overrides.get(&comp.id), sim_firmware) {
                    (Some(hex), _) => Ok(hex.clone()),
                    (None, None) => Err("no program loaded".to_string()),
                    (None, Some(EXAMPLE_FIRMWARE)) => Ok(builtin_firmware_hex_for_variant(variant)),
                    (None, Some(path)) => load_sandboxed_firmware(path, &opts.sanitize_policy)
                        .and_then(|file| {
                            read_firmware(&file, variant)
                                .map_err(|e| format!("firmware `{path}` can't be used: {e}"))
                        })
                        .map(|firmware| {
                            symbols = firmware.symbols;
                            firmware.hex
                        }),
                };
                // A chip without a program is blank, as it comes from the factory.
                let firmware_hex = match loaded {
                    Ok(hex) => {
                        if let Some(difference) = variant.difference_from(&comp.value) {
                            add_note(&mut model_notes, comp, false, difference.to_string());
                        }
                        Some(hex)
                    }
                    Err(why) => {
                        let reason = format!("{why}, so its pins do nothing");
                        add_note(&mut model_notes, comp, true, reason);
                        None
                    }
                };

                // Either may say that it is an Arduino, which numbers its pins itself.
                let symbol = format!("{} {}", comp.lib_id, comp.value);
                let mut pin_nodes: HashMap<String, String> = HashMap::new();
                let mut vcc_node = "0".to_string();
                let mut gnd_node = "0".to_string();
                for pid in &comp.pins {
                    let Some(pin) = doc.pins.get(pid.0 as usize) else {
                        continue;
                    };
                    let Some(nid) = pin.net else {
                        continue;
                    };
                    let Some(net) = doc.nets.get(nid.0 as usize) else {
                        continue;
                    };
                    let sp_node = net_map
                        .get(&net.name)
                        .cloned()
                        .unwrap_or_else(|| sanitize_node_name(&net.name));
                    let canon = variant.pin_named(&symbol, &pin.name);
                    if matches!(canon.as_str(), "VCC" | "AVCC" | "VDD") {
                        vcc_node.clone_from(&sp_node);
                        pin_nodes.insert("VCC".to_string(), sp_node);
                    } else if matches!(canon.as_str(), "GND" | "AGND" | "VSS") {
                        gnd_node.clone_from(&sp_node);
                        pin_nodes.insert("GND".to_string(), sp_node);
                    } else if matches!(canon.as_str(), "AREF" | "RESET" | "NRST" | "BOOT0") {
                        pin_nodes.insert(canon, sp_node);
                    } else if firmware_hex.is_some() && is_mcu_gpio_pin(&canon) {
                        // Boards such as the Arduino Uno R3 bring some pins out twice.
                        if let Some(first) = pin_nodes.get(&canon) {
                            if *first != sp_node {
                                let _ = writeln!(
                                    body_lines,
                                    "R_MCU_{safe_ref}_{canon}_{sp_node} {first} {sp_node} 1m"
                                );
                            }
                            continue;
                        }
                        if net.pins.len() < 2
                            && !opts.virtual_bench.iter().any(|b| b.is_on(&net.name))
                        {
                            // Nothing loads this pin: it has the voltage the chip gives it.
                            let _ = writeln!(
                                body_lines,
                                "V_MCU_V_{safe_ref}_{canon} {sp_node} 0 dc 0 external"
                            );
                            pin_nodes.insert(canon, sp_node);
                            continue;
                        }
                        let pin_l = canon.to_ascii_lowercase();
                        let ref_l = safe_ref.to_ascii_lowercase();
                        let v_node = format!("mcu_v_{ref_l}_{pin_l}");
                        let g_node = format!("mcu_g_{ref_l}_{pin_l}");
                        // The worker fills in these two sources, and ends a step where a pin
                        // switches. A filter behind them would ring at such steps.
                        for (kind, node) in [("V", &v_node), ("G", &g_node)] {
                            let _ = writeln!(
                                body_lines,
                                "V_MCU_{kind}_{safe_ref}_{canon} {node} 0 dc 0 external"
                            );
                        }
                        let _ = writeln!(
                            body_lines,
                            "B_MCU_{safe_ref}_{canon} {sp_node} 0 I=(v({sp_node}) - v({v_node})) * max(1e-7, v({g_node}))"
                        );
                        pin_nodes.insert(canon, sp_node);
                    }
                }
                if vcc_node != gnd_node {
                    let _ = writeln!(body_lines, "R_MCU_VDD_{safe_ref} {vcc_node} {gnd_node} 625");
                }
                let Some(firmware_hex) = firmware_hex else {
                    continue;
                };
                mcu_specs.push(McuRunSpec {
                    reference: comp.reference.clone(),
                    variant,
                    f_cpu_hz,
                    firmware_hex,
                    pin_nodes,
                    uart_rx_input: opts.mcu_uart_rx.get(&comp.id).cloned().unwrap_or_default(),
                    symbols,
                    watch: opts.mcu_watch.get(&comp.id).and_then(|w| {
                        let net = net_map.get(&w.net)?.clone();
                        Some(McuWatch { net, ..w.clone() })
                    }),
                    crystal: match clock_hz {
                        Some(_) => Crystal::Drawn,
                        None if lacks_crystal(doc, comp) => Crystal::Missing,
                        None => Crystal::Unknown,
                    },
                });
            }
            ComponentClass::DnpMechanical => {}
        }
    }

    for (comp, safe_ref) in designed {
        let Some(design) = regulators.designs.get(&comp.id) else {
            continue;
        };
        let node = |id: Option<NetId>| {
            id.and_then(|id| doc.nets.get(id.0 as usize))
                .and_then(|n| net_map.get(&n.name))
                .map_or("0", String::as_str)
        };
        if let Some((converter, corner)) =
            opts.converter.as_ref().filter(|_| is_averaged(opts, comp))
        {
            let nets = converter.nets;
            let nodes = Nodes {
                input: node(Some(nets.input)).to_string(),
                ground: node(nets.ground).to_string(),
                switch: node(Some(nets.switch)).to_string(),
                output: node(Some(nets.output)).to_string(),
                feedback: LOOP_PIN_NODE.to_string(),
                comp: node(nets.comp).to_string(),
            };
            body_lines.push_str(&converter.card(
                &safe_ref,
                design.reference_volts,
                *corner,
                &nodes,
            ));
            continue;
        }
        let ohms = |(reference, value): &(String, f64)| {
            param_bindings
                .get(reference)
                .map_or_else(|| format!("{value:e}"), |p| format!("{{{p}}}"))
        };
        body_lines.push_str(&design_card(
            design,
            &safe_ref,
            [
                node(Some(design.input)),
                node(design.ground),
                node(Some(design.output)),
            ],
            &format!("{}/{}", ohms(&design.upper), ohms(&design.lower)),
        ));
        // What counts for a regulator is the current it delivers.
        ammeter_branches.insert(
            comp.reference.clone(),
            format!("v_reg_{}#branch", safe_ref.to_ascii_lowercase()),
        );
    }
    driven_power_nets.extend(
        doc.nets
            .iter()
            .filter(|n| regulators.fed.contains(&n.id))
            .filter_map(|n| net_map.get(&n.name).cloned()),
    );

    // A supply named after its voltage (`+3V3`, `-12V`, a label `V33`) is held there ONLY when no explicit `VSOURCE` already drives that rail!
    let added: HashMap<&str, f64> = opts
        .virtual_bench
        .iter()
        .filter_map(|vb| match vb {
            VirtualBenchElement::Supply { net_name, volts } => Some((net_name.as_str(), *volts)),
            _ => None,
        })
        .collect();
    // `AV33` behind a ferrite bead gets its power from `V33`. Held on its own as well, it would take
    // nothing from there, and the two sources would push a current round through the bead.
    let driven: HashSet<NetId> = doc
        .nets
        .iter()
        .filter(|n| {
            net_map
                .get(&n.name)
                .is_some_and(|sp| driven_power_nets.contains(sp))
        })
        .map(|n| n.id)
        .chain(outside.iter().map(|(net, ..)| *net))
        .collect();
    let known: Vec<(NetId, Option<f64>)> = supplies
        .iter()
        .copied()
        .chain(outside.iter().map(|&(net, volts, ..)| (net, Some(volts))))
        .collect();
    let passed_on = supply_names::fed_by_another(doc, &known, &driven);
    let mut rails: Vec<Rail> = Vec::new();
    for (i, c) in opts.added_capacitors.iter().enumerate() {
        let is_sound = c.farads.is_finite() && c.farads > 0.0 && c.ohm.is_finite();
        if let Some(node) = net_map.get(&c.net).filter(|n| *n != "0" && is_sound) {
            let ohm = c.ohm.max(1e-4);
            let _ = writeln!(body_lines, "R_ADDED_{i} {node} int_added_{i} {ohm:e}");
            let _ = writeln!(body_lines, "C_ADDED_{i} int_added_{i} 0 {:e}", c.farads);
        }
    }
    for (net, volts, part) in outside {
        let net = &doc.nets[net.0 as usize].name;
        let Some(node) = net_map.get(net) else {
            continue;
        };
        if driven_power_nets.insert(node.clone()) {
            let _ = writeln!(body_lines, "V_PWR_{node} {node} 0 dc {volts:e}");
            rails.push(Rail {
                net: net.clone(),
                volts: Some(volts),
                from: RailSource::Part,
                part: Some(part.to_string()),
            });
        }
    }
    for (net, by_name) in supplies {
        let net_name = doc.nets[net.0 as usize].name.clone();
        let Some(sp_node) = net_map.get(&net_name) else {
            continue;
        };
        if rails.iter().any(|r| r.net == net_name) {
            continue;
        }
        let (volts, from) = if driven_power_nets.contains(sp_node) {
            (None, RailSource::Schematic)
        } else if let Some(v) = added.get(net_name.as_str()) {
            (Some(*v), RailSource::Added)
        } else if passed_on.contains(&net) {
            (None, RailSource::Schematic)
        } else if by_name.is_some() {
            (by_name, RailSource::Name)
        } else {
            (None, RailSource::Unknown)
        };
        if let (Some(v), RailSource::Name) = (volts, from) {
            let _ = writeln!(body_lines, "V_PWR_{sp_node} {sp_node} 0 dc {v:e}");
        }
        rails.push(Rail {
            net: net_name,
            volts,
            from,
            part: None,
        });
    }

    // Both signals of the double-injection method; only one is active per run. The voltage source
    // also measures the current that returns to the loop's driver.
    if let (Some(probe), Some(pid)) = (&opts.loop_probe, probe_pin) {
        let net = doc
            .pins
            .get(pid.0 as usize)
            .and_then(|p| p.net)
            .and_then(|n| doc.nets.get(n.0 as usize))
            .and_then(|n| net_map.get(&n.name));
        if let Some(net) = net {
            let (v, i) = match probe.injection {
                LoopInjection::Voltage => (1, 0),
                LoopInjection::Current => (0, 1),
            };
            let _ = writeln!(body_lines, "V_LOOP_PROBE {net} {LOOP_PIN_NODE} dc 0 ac {v}");
            let _ = writeln!(body_lines, "I_LOOP_PROBE 0 {LOOP_PIN_NODE} dc 0 ac {i}");
        }
    }

    // Inject Virtual Bench overlays (`FR-SIM-05`)
    for (i, vb) in opts.virtual_bench.iter().enumerate() {
        match vb {
            VirtualBenchElement::ScopeProbeLoad { net_name } => {
                let sp = net_map
                    .get(net_name)
                    .cloned()
                    .unwrap_or_else(|| sanitize_node_name(net_name));
                let _ = writeln!(body_lines, "R_VPROBE_{i} {sp} 0 10Meg");
                let _ = writeln!(body_lines, "C_VPROBE_{i} {sp} 0 10p");
            }
            VirtualBenchElement::Jumper { net_a, net_b } => {
                let na = net_map
                    .get(net_a)
                    .cloned()
                    .unwrap_or_else(|| sanitize_node_name(net_a));
                let nb = net_map
                    .get(net_b)
                    .cloned()
                    .unwrap_or_else(|| sanitize_node_name(net_b));
                let _ = writeln!(body_lines, "R_VJUMP_{i} {na} {nb} 1m");
            }
            VirtualBenchElement::Fault { .. } => {}
            VirtualBenchElement::ChipLoad(load) => {
                // Drawing on without any supply left would pull the net below ground.
                if let Some(sp) = net_map.get(&load.net).filter(|sp| *sp != "0") {
                    if load.amps.is_finite() {
                        let _ = writeln!(
                            body_lines,
                            "B_LOAD_{i} {sp} 0 I={:e}*min(1,max(0,2*v({sp})))",
                            load.amps
                        );
                    }
                }
            }
            VirtualBenchElement::Supply { net_name, volts } => {
                let sp = net_map
                    .get(net_name)
                    .cloned()
                    .unwrap_or_else(|| sanitize_node_name(net_name));
                if sp != "0" && volts.is_finite() && !driven_power_nets.contains(&sp) {
                    let _ = writeln!(body_lines, "V_SUPPLY_{i} {sp} 0 dc {volts:e}");
                }
            }
            VirtualBenchElement::VirtualFunctionGen {
                net_name,
                waveform,
                v_offset,
                v_amp,
                freq_hz,
                f_stop_hz,
                duty,
                r_series_ohm,
            } => {
                let sp = net_map
                    .get(net_name)
                    .cloned()
                    .unwrap_or_else(|| sanitize_node_name(net_name));
                if sp != "0" {
                    let src_node = format!("int_vfg_{i}");
                    let r_ser = r_series_ohm.unwrap_or(1.0).clamp(1e-3, 1e6);
                    let f0 = freq_hz.max(1e-3);
                    let per = 1.0 / f0;
                    let v_lo = v_offset - v_amp;
                    let v_hi = v_offset + v_amp;
                    match waveform {
                        // How it moves over time does not matter here: only what it does to the rest.
                        _ if matches!(
                            analysis,
                            AnalysisConfig::AcSmallSignal { .. } | AnalysisConfig::Noise { .. }
                        ) =>
                        {
                            let _ =
                                writeln!(body_lines, "V_VFG_{i} {src_node} 0 dc {v_offset:e} ac 1");
                        }
                        FunctionGenWaveform::Sine => {
                            let _ = writeln!(
                                body_lines,
                                "V_VFG_{i} {src_node} 0 dc {v_offset:e} ac {v_amp:e} SIN({v_offset:e} {v_amp:e} {f0:e})"
                            );
                        }
                        FunctionGenWaveform::Square => {
                            let d = duty.unwrap_or(0.5).clamp(0.02, 0.98);
                            let tr = (per * 0.005).clamp(1e-9, 1e-4);
                            let pw = (per * d - tr).max(1e-9);
                            let _ = writeln!(
                                body_lines,
                                "V_VFG_{i} {src_node} 0 dc {v_lo:e} PULSE({v_lo:e} {v_hi:e} 0 {tr:e} {tr:e} {pw:e} {per:e})"
                            );
                        }
                        FunctionGenWaveform::Triangle => {
                            let half = (per * 0.5).max(1e-9);
                            let _ = writeln!(
                                body_lines,
                                "V_VFG_{i} {src_node} 0 dc {v_lo:e} PULSE({v_lo:e} {v_hi:e} 0 {half:e} {half:e} 1n {per:e})"
                            );
                        }
                        FunctionGenWaveform::Step => {
                            let td = (per * 0.1).clamp(1e-9, 1.0);
                            let tr = (per * 0.005).clamp(1e-9, 1e-4);
                            let _ = writeln!(
                                body_lines,
                                "V_VFG_{i} {src_node} 0 dc {v_offset:e} PULSE({v_offset:e} {v_hi:e} {td:e} {tr:e} {tr:e} 1e6 2e6)"
                            );
                        }
                        FunctionGenWaveform::Chirp => {
                            let f1 = f_stop_hz.unwrap_or(f0 * 10.0).max(f0);
                            let t_sweep = match analysis {
                                AnalysisConfig::Transient { stop_s, .. } if *stop_s > 0.0 => {
                                    *stop_s
                                }
                                _ => (per * 10.0).max(1e-4),
                            };
                            let k = (f1 - f0) / t_sweep.max(1e-9);
                            let _ = writeln!(
                                body_lines,
                                "B_VFG_{i} {src_node} 0 V={v_offset:e} + ({v_amp:e})*sin(6.283185307*({f0:e}*time + 0.5*({k:e})*time*time))"
                            );
                        }
                        FunctionGenWaveform::Prbs => {
                            // 7-bit maximal-length LFSR (x^7 + x^6 + 1) rendered as real SPICE PWL!
                            let bit_t = (0.5 / f0).max(1e-9);
                            let tr = (bit_t * 0.05).clamp(1e-9, bit_t * 0.2);
                            let mut lfsr: u8 = 0x5A;
                            let mut pwl = String::new();
                            let mut t_cur = 0.0_f64;
                            for bit_idx in 0..48 {
                                let out_bit = lfsr & 1;
                                let next_bit = ((lfsr >> 6) ^ (lfsr >> 5)) & 1;
                                lfsr = ((lfsr << 1) | next_bit) & 0x7F;
                                if lfsr == 0 {
                                    lfsr = 0x5A;
                                }
                                let v_lvl = if out_bit == 1 { v_hi } else { v_lo };
                                if bit_idx == 0 {
                                    let _ = write!(pwl, "0 {v_lvl:e}");
                                } else {
                                    let _ = write!(pwl, " {:e} {v_lvl:e}", t_cur + tr);
                                }
                                t_cur += bit_t;
                                let _ = write!(pwl, " {t_cur:e} {v_lvl:e}");
                            }
                            let _ = writeln!(body_lines, "V_VFG_{i} {src_node} 0 PWL({pwl})");
                        }
                    }
                    let _ = writeln!(body_lines, "R_VFG_{i} {src_node} {sp} {r_ser:e}");
                }
            }
            VirtualBenchElement::DynamicStepLoad {
                net_name,
                i_low_a,
                i_high_a,
                t_delay_s,
                t_rise_s,
                t_width_s,
                t_period_s,
            } => {
                let sp = net_map
                    .get(net_name)
                    .cloned()
                    .unwrap_or_else(|| sanitize_node_name(net_name));
                if sp != "0" {
                    let td = t_delay_s.max(0.0);
                    let tr = t_rise_s.max(1e-9);
                    let pw = t_width_s.max(tr);
                    let per = t_period_s.max(pw + 2.0 * tr);
                    let _ = writeln!(
                        body_lines,
                        "I_VLOAD_{i} {sp} 0 PULSE({i_low_a:e} {i_high_a:e} {td:e} {tr:e} {tr:e} {pw:e} {per:e})"
                    );
                }
            }
            VirtualBenchElement::NodeFaultSwitch { net_name, mode } => {
                let sp = net_map
                    .get(net_name)
                    .cloned()
                    .unwrap_or_else(|| sanitize_node_name(net_name));
                if sp != "0" {
                    match mode {
                        NodeFaultMode::ShortToGnd => {
                            let _ = writeln!(body_lines, "R_VFLT_GND_{i} {sp} 0 1m");
                        }
                        NodeFaultMode::OpenSeries => {
                            let split_node = format!("{sp}_vopen_{i}");
                            let mut replaced = false;
                            let mut new_body = String::with_capacity(body_lines.len() + 64);
                            for line in body_lines.lines() {
                                if !replaced
                                    && !line.starts_with('*')
                                    && !line.starts_with('V')
                                    && !line.starts_with('I')
                                {
                                    let toks: Vec<&str> = line.split_whitespace().collect();
                                    if toks.len() >= 3 && toks[1] == sp {
                                        let mut mod_toks = toks;
                                        mod_toks[1] = split_node.as_str();
                                        let _ = writeln!(new_body, "{}", mod_toks.join(" "));
                                        replaced = true;
                                        continue;
                                    }
                                }
                                let _ = writeln!(new_body, "{line}");
                            }
                            body_lines = new_body;
                            let _ = writeln!(body_lines, "R_VFLT_OPEN_{i} {sp} {split_node} 1G");
                        }
                    }
                }
            }
        }
    }

    if let Some(wiring) = &opts.wiring {
        body_lines.push_str(&wiring.elements(&net_map));
    }

    // The zero of an isolated side sits near ours, or its voltages would be split around it:
    // 3.3 V would read as +1.6 V and -1.7 V. One gigaohm takes nothing from a circuit.
    for net in doc.nets.iter().filter(|n| n.is_return) {
        if let Some(node) = net_map.get(&net.name) {
            let _ = writeln!(body_lines, "G_ZERO_{node} {node} 0 {node} 0 1e-9");
        }
    }
    let body_lines = apply_supply_case(&body_lines, &opts.supply_case, &net_map);

    for inc in &includes_needed {
        deck.push_str(inc);
        deck.push('\n');
    }
    deck.push_str(&param_lines);
    deck.push_str(&body_lines);
    deck.push_str(&leaks_for_floating_nets(&body_lines, leak));

    for dir in &doc.spice_directives {
        deck.push_str(dir);
        deck.push('\n');
    }
    for model_card in &models_needed {
        deck.push_str(&with_leaky_pins(model_card, leak));
        deck.push('\n');
    }
    for extra in &opts.extra_models {
        deck.push_str(extra);
        deck.push('\n');
    }

    // Emit state-preserving initial node voltages (`.ic v(node)=val`) for Manual-Armed Live Bench (`FR-SIM-14`)
    if !opts.initial_node_voltages.is_empty() {
        let mut ic_entries: Vec<(String, f64)> = opts
            .initial_node_voltages
            .iter()
            .filter_map(|(net, &v)| {
                if !v.is_finite() {
                    return None;
                }
                let sp = net_map
                    .get(net)
                    .cloned()
                    .unwrap_or_else(|| sanitize_node_name(net));
                if sp == "0" || sp.starts_with("am_") || sp.contains("#branch") {
                    return None;
                }
                Some((sp, v))
            })
            .collect();
        ic_entries.sort_by(|a, b| a.0.cmp(&b.0));
        ic_entries.dedup_by(|a, b| a.0 == b.0);
        for (sp, v) in ic_entries {
            let _ = writeln!(deck, ".ic v({sp})={v:e}");
        }
    }

    // When real AVR MCUs are present in a transient run, cap max timestep cleanly via `.tran`
    // so hardware PWM & GPIO edges stay crisp without fighting ngspice's internal step control.
    let analysis_card = if mcu_specs.is_empty() && devices.is_empty() {
        analysis.to_spice_card()
    } else {
        match analysis {
            AnalysisConfig::Transient {
                step_s,
                stop_s,
                start_s,
                max_step_s,
                uic,
            } => {
                // Without a program, nothing changes by itself between two clocks from the circuit.
                let most = if mcu_specs.is_empty() {
                    f64::MAX
                } else {
                    2.0e-6
                };
                let mcu_cap = (stop_s / 250.0).max(1e-7).min(most);
                let capped_max = Some(max_step_s.map_or(mcu_cap, |m| m.min(mcu_cap)));
                let capped_step = step_s.min(mcu_cap);
                AnalysisConfig::Transient {
                    step_s: capped_step,
                    stop_s: *stop_s,
                    start_s: *start_s,
                    max_step_s: capped_max,
                    uic: *uic,
                }
                .to_spice_card()
            }
            other => other.to_spice_card(),
        }
    };
    deck.push_str(&analysis_card);
    deck.push_str("\n.end\n");

    // `I(U1)` keeps working for a chip whose only simulated unit is shown as `U1A`.
    let mut whole: HashMap<&str, Vec<&String>> = HashMap::new();
    for comp in &doc.components {
        if let Some(branch) = ammeter_branches.get(&comp.reference) {
            whole.entry(&comp.part).or_default().push(branch);
        }
    }
    let aliases: Vec<(String, String)> = whole
        .into_iter()
        .filter(|(part, units)| units.len() == 1 && !ammeter_branches.contains_key(*part))
        .map(|(part, units)| (part.to_string(), units[0].clone()))
        .collect();
    ammeter_branches.extend(aliases);

    let has_signal = !mcu_specs.is_empty()
        || opts.virtual_bench.iter().any(|vb| {
            matches!(
                vb,
                VirtualBenchElement::VirtualFunctionGen { .. }
                    | VirtualBenchElement::DynamicStepLoad { .. }
            )
        })
        || doc.components.iter().any(|c| {
            ComponentClass::classify(c) == ComponentClass::Source && source_wave(c).is_some()
        });
    if !opts.libraries.is_empty() {
        let mut shelf = Shelf::default();
        for library in &opts.libraries {
            shelf.add(Arc::clone(library));
        }
        let lines = shelf
            .lines_for(&deck.lines().skip(1).collect::<Vec<_>>())
            .map_err(SanitizeError::from)?;
        let end = deck.rfind("\n.end").unwrap_or(deck.len());
        deck.insert_str(end, &format!("\n{}", lines.join("\n")));
    }
    let sanitized = sanitize_spice_deck(&deck, &opts.sanitize_policy)?;
    Ok(GeneratedDeck {
        spice_deck: sanitized,
        param_bindings,
        ammeter_branches,
        net_map,
        chips: Chips {
            mcus: mcu_specs,
            devices,
            resume: false,
        },
        source_elements,
        resistor_elements,
        model_notes,
        rails,
        has_signal,
    })
}

/// The simulated chip that comes closest to a part, and whether it is of the same family.
#[must_use]
pub fn mcu_variant(comp: &SchematicComponent) -> Option<McuVariant> {
    McuVariant::from_name(&comp.value)
        .or_else(|| McuVariant::from_name(&comp.lib_id))
        .or_else(
            || match comp.prop("Sim.Device")?.to_ascii_uppercase().as_str() {
                "AVR" => Some(McuVariant::ATmega328P),
                "ARM" => Some(McuVariant::Stm32F0),
                "RISCV" | "RV32" => Some(McuVariant::Rv32Imac),
                _ => None,
            },
        )
}

/// Nothing is connected to the pin of a bare STM32 that a crystal belongs to.
fn lacks_crystal(doc: &SchematicDocument, comp: &SchematicComponent) -> bool {
    if comp.lib_id.starts_with("MCU_Module") {
        return false;
    }
    let pins = || comp.pins.iter().filter_map(|p| doc.pins.get(p.0 as usize));
    let named = |name: &str| pins().find(|p| p.name.split(['/', '-']).any(|w| w == name));
    // The smaller STM32F1 have it on PD0.
    let pin = ["OSC_IN", "PH0", "PD0"].iter().find_map(|n| named(n));
    pin.is_some_and(|pin| {
        let net = pin.net.and_then(|n| doc.nets.get(n.0 as usize));
        net.map_or(true, |n| n.pins.len() < 2)
    })
}

fn load_sandboxed_firmware(raw_path: &str, policy: &SanitizePolicy) -> Result<Vec<u8>, String> {
    let expanded = if let Some(ref proj) = policy.project_dir {
        raw_path.replace("${KIPRJMOD}", &proj.to_string_lossy())
    } else {
        raw_path.to_string()
    };
    let candidate = {
        let p = std::path::PathBuf::from(&expanded);
        if p.is_absolute() {
            p
        } else if let Some(ref proj) = policy.project_dir {
            proj.join(p)
        } else {
            p
        }
    };
    let unread = |e: std::io::Error| format!("firmware `{raw_path}` can't be read ({e})");
    let canon = std::fs::canonicalize(&candidate).map_err(unread)?;
    let allowed = policy
        .allowed_roots
        .iter()
        .any(|r| std::fs::canonicalize(r).is_ok_and(|cr| canon.starts_with(cr)));
    if !policy.allowed_roots.is_empty() && !allowed {
        return Err(format!(
            "firmware `{raw_path}` is outside the project's folder, where it isn't read without asking"
        ));
    }
    std::fs::read(canon).map_err(unread)
}

fn choose_ac_excitation_source(
    doc: &SchematicDocument,
    opts: &DeckOptions,
) -> Result<Option<ComponentId>, DeckError> {
    let sources: Vec<&SchematicComponent> = doc
        .components
        .iter()
        .filter(|c| ComponentClass::classify(c) == ComponentClass::Source)
        .collect();
    let Some(ref requested) = opts.ac_source_ref else {
        return Ok(default_ac_source(&sources));
    };
    // Exciting a different source than the one asked for would give a plausible but wrong answer.
    sources
        .iter()
        .find(|c| c.reference.eq_ignore_ascii_case(requested))
        .map(|c| Some(c.id))
        .ok_or_else(|| DeckError::UnknownAcSource {
            requested: requested.clone(),
            available: if sources.is_empty() {
                "none".to_string()
            } else {
                sources
                    .iter()
                    .map(|c| c.reference.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            },
        })
}

fn default_ac_source(sources: &[&SchematicComponent]) -> Option<ComponentId> {
    if sources.is_empty() {
        return None;
    }
    // 1. Source already declaring explicit `AC`
    if let Some(s) = sources.iter().find(|c| {
        let v = c.value.to_ascii_uppercase();
        let p = c.prop("Sim.Params").unwrap_or("").to_ascii_uppercase();
        v.contains("AC ") || p.contains("AC=") || p.contains("AC ")
    }) {
        return Some(s.id);
    }
    // 2. Time-varying signal source (`PULSE`, `SIN`, `PWL`, `VSIN`, `VPULSE`)
    if let Some(s) = sources.iter().find(|c| {
        let v = c.value.to_ascii_uppercase();
        let t = c.prop("Sim.Type").unwrap_or("").to_ascii_uppercase();
        let lib = c.lib_id.to_ascii_uppercase();
        v.starts_with("PULSE")
            || v.starts_with("SIN")
            || v.starts_with("PWL")
            || matches!(t.as_str(), "PULSE" | "SIN" | "AC")
            || lib.contains("VPULSE")
            || lib.contains("VSIN")
    }) {
        return Some(s.id);
    }
    // 3. Signal-named source (`VIN`, `VSIG`, `V_IN`, `VSRC`, `IIN`) rather than supply (`VCC`, `VDD`, `V_SUP`)
    if let Some(s) = sources.iter().find(|c| {
        let r = c.reference.to_ascii_uppercase();
        r.contains("IN") || r.contains("SIG") || r.contains("SRC") || r.contains("GEN")
    }) {
        return Some(s.id);
    }
    // 4. First non-supply source, else first source
    sources
        .iter()
        .find(|c| {
            let r = c.reference.to_ascii_uppercase();
            !(r.contains("VCC")
                || r.contains("VDD")
                || r.contains("VEE")
                || r.contains("VSS")
                || r.contains("SUP"))
        })
        .or_else(|| sources.first())
        .map(|c| c.id)
}

/// Voltage of a supply named by it: `+3V3`, `-12V`.
pub(crate) fn power_name_volts(name: &str) -> Option<f64> {
    let s = name.trim().to_ascii_uppercase();
    if s.is_empty()
        || matches!(
            s.as_str(),
            "0" | "GND" | "GNDREF" | "VCC" | "VDD" | "VEE" | "VSS"
        )
    {
        return None;
    }
    let sign = if s.starts_with('-') {
        -1.0
    } else if s.starts_with('+') {
        1.0
    } else {
        return None;
    };
    let body = &s[1..];
    // Handle `+3V3` -> 3.3, `+1V8` -> 1.8, `+5V` -> 5.0, `+12V` -> 12.0, `+3.3V` -> 3.3, `-15V` -> -15.0
    if let Some((whole, frac)) = body.split_once('V') {
        if whole.is_empty() {
            return None;
        }
        let num_str = if frac.is_empty() {
            whole.to_string()
        } else if frac.bytes().all(|b| b.is_ascii_digit()) {
            format!("{whole}.{frac}")
        } else {
            return None;
        };
        if let Ok(v) = num_str.parse::<f64>() {
            if v.is_finite() && v > 0.0 && v <= 1000.0 {
                return Some(sign * v);
            }
        }
    }
    None
}

fn merge_opamp_5_nodes(
    doc: &SchematicDocument,
    comp: &SchematicComponent,
    net_map: &HashMap<String, String>,
    unit_nodes: &[String],
    probe_pin: Option<PinId>,
) -> Vec<String> {
    let mut in_p = unit_nodes.first().cloned();
    let mut in_n = unit_nodes.get(1).cloned();
    let mut out = unit_nodes.get(2).cloned();
    let mut v_pos: Option<String> = None;
    let mut v_neg: Option<String> = None;

    // Supply pins may be drawn on any unit of the chip. Signal pins belong to this unit only:
    // every half of a dual op-amp has its own `+`, `-` and output.
    for unit in &doc.components {
        if unit.part != comp.part {
            continue;
        }
        let is_this_unit = unit.id == comp.id;
        for &pid in &unit.pins {
            let Some(pin) = doc.pins.get(pid.0 as usize) else {
                continue;
            };
            let node = if probe_pin == Some(pid) {
                Some(LOOP_PIN_NODE.to_string())
            } else {
                pin.net
                    .and_then(|nid| doc.nets.get(nid.0 as usize))
                    .and_then(|n| net_map.get(&n.name))
                    .cloned()
            };
            let Some(node) = node else { continue };
            match pin.name.trim().to_ascii_uppercase().as_str() {
                "+" | "IN+" | "INP" | "NONINV" if is_this_unit => in_p = Some(node),
                "-" | "IN-" | "INN" | "INV" if is_this_unit => in_n = Some(node),
                "OUT" | "O" | "VO" | "VOUT" | "~" | "" if is_this_unit => out = Some(node),
                "V+" | "VCC" | "VDD" | "VS+" => v_pos = Some(node),
                "V-" | "VEE" | "VSS" | "VS-" => v_neg = Some(node),
                "GND" if v_neg.is_none() => v_neg = Some(node),
                _ => {}
            }
        }
    }

    vec![
        in_p.unwrap_or_else(|| "0".to_string()),
        in_n.unwrap_or_else(|| "0".to_string()),
        v_pos.unwrap_or_else(|| {
            net_map
                .get("VDD")
                .or_else(|| net_map.get("VCC"))
                .cloned()
                .unwrap_or_else(|| "0".to_string())
        }),
        v_neg.unwrap_or_else(|| {
            net_map
                .get("VSS")
                .or_else(|| net_map.get("VEE"))
                .cloned()
                .unwrap_or_else(|| "0".to_string())
        }),
        out.unwrap_or_else(|| "0".to_string()),
    ]
}

/// What the text on the sheets defines.
#[derive(Default)]
struct OnSheet {
    models: BTreeSet<String>,
    params: BTreeSet<String>,
}

struct ResolvedModel {
    /// Model to instantiate, or why the part has to be left out.
    name: Result<String, String>,
    /// Pin count of a built-in model. A user's own model is taken as it is.
    pins: Option<usize>,
    /// Set when `name` is similar to the part but not the part itself.
    stand_in: Option<String>,
    /// The library that has it, and its name there.
    library: Option<(Arc<Library>, String)>,
}

impl ResolvedModel {
    /// A part of a library, or why it can't be simulated.
    fn from_library(library: Arc<Library>, part: &str, on_sheet: &OnSheet) -> Self {
        let found = library.part_with(part, &on_sheet.params);
        let ignored = found.as_ref().map_or(&[][..], |t| &t.ignored);
        Self {
            stand_in: (!ignored.is_empty()).then(|| {
                format!(
                    "{} in its model has no effect: ngspice does not simulate it",
                    ignored.join(", ").to_uppercase()
                )
            }),
            name: found
                .map(|_| library.called(part, false))
                .map_err(|e| e.to_string()),
            pins: None,
            library: Some((library, part.to_string())),
        }
    }
}

fn resolve_model(
    comp: &SchematicComponent,
    class: ComponentClass,
    on_sheet: &OnSheet,
    opts: &DeckOptions,
    models_needed: &mut BTreeSet<String>,
    includes_needed: &mut BTreeSet<String>,
) -> Result<ResolvedModel, DeckError> {
    let policy = &opts.sanitize_policy;
    // KiCad's own library of ideal parts, which its symbols name by a path on the user's computer.
    if let Some(name) = comp.prop("Sim.Name").map(str::trim) {
        if let Some((_, card)) = KICAD_BUILT_IN
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
        {
            models_needed.insert((*card).to_string());
            let mut call = name.to_string();
            for (k, v) in sim_params(comp.prop("Sim.Params").unwrap_or("")) {
                let _ = write!(call, " {k}={v}");
            }
            return Ok(ResolvedModel {
                name: Ok(sanitize_spice_token(&call)?),
                pins: None,
                stand_in: None,
                library: None,
            });
        }
    }

    // Emit `.include` for KiCad `Sim.Library` ONLY when the referenced file actually exists inside
    // authorized roots; otherwise gracefully fall back to curated/behavioral models!
    let mut missing_lib = None;
    let named = comp.prop("Sim.Name").filter(|s| !s.trim().is_empty());
    let candidate = named.unwrap_or(&comp.value).trim();
    if let Some(lib_path) = comp
        .prop("Sim.Library")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let safe_lib = sanitize_spice_token(lib_path)?;
        let expanded = policy.project_dir.as_ref().map_or_else(
            || std::path::PathBuf::from(&safe_lib),
            |pd| {
                let p = std::path::Path::new(&safe_lib);
                if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    pd.join(p)
                }
            },
        );
        let allowed_hit = expanded.is_file()
            && (policy.allowed_roots.is_empty()
                || std::fs::canonicalize(&expanded).is_ok_and(|c| {
                    policy
                        .allowed_roots
                        .iter()
                        .any(|r| std::fs::canonicalize(r).is_ok_and(|rc| c.starts_with(rc)))
                }));
        if allowed_hit {
            match Library::shared(&expanded, None, &|p| policy.may_read(p)) {
                Ok(library) if library.has(candidate) => {
                    let found = ResolvedModel::from_library(library, candidate, on_sheet);
                    if found.name.is_ok() {
                        includes_needed.insert(format!(".include \"{safe_lib}\""));
                    }
                    return Ok(found);
                }
                Ok(library) => {
                    missing_lib = Some(format!("`{candidate}` is not in {}", library.file()));
                }
                Err(why) => {
                    return Ok(ResolvedModel {
                        name: Err(why.to_string()),
                        pins: None,
                        stand_in: None,
                        library: None,
                    })
                }
            }
        } else {
            missing_lib = Some(format!("model file `{safe_lib}` not found"));
        }
    }

    let cand_clean = sanitize_node_name(candidate);

    // 1. Explicitly defined in schematic directives or `extra_models`, or in a library the user opened
    if on_sheet.models.contains(&cand_clean.to_ascii_uppercase()) {
        return Ok(ResolvedModel {
            name: Ok(cand_clean),
            pins: None,
            stand_in: None,
            library: None,
        });
    }
    if let Some(library) = opts.libraries.iter().find(|l| l.has(candidate)) {
        return Ok(ResolvedModel::from_library(
            Arc::clone(library),
            candidate,
            on_sheet,
        ));
    }

    // 2. Built-in models: exact, or a stand-in whose type is certain. Never a guess.
    let because = |reason: String| match &missing_lib {
        Some(problem) => format!("{problem}; {reason}"),
        None => reason,
    };
    let sim_device = comp.prop("Sim.Device").unwrap_or("");
    let mut found = match_model(class, candidate, &comp.lib_id, sim_device, &comp.about);
    if named.is_some() && !matches!(found, ModelMatch::Exact(_)) {
        // An unknown `Sim.Name` may still sit on a part whose value we know.
        let by_value = match_model(class, &comp.value, &comp.lib_id, sim_device, &comp.about);
        if !matches!(by_value, ModelMatch::LeftOut { .. }) {
            found = by_value;
        }
    }
    Ok(match found {
        ModelMatch::Exact(m) => {
            models_needed.insert(m.spice_card.to_string());
            ResolvedModel {
                name: Ok(m.name.to_string()),
                pins: Some(m.pins.len()),
                stand_in: missing_lib
                    .as_ref()
                    .map(|_| because(format!("using the built-in {}", m.name))),
                library: None,
            }
        }
        ModelMatch::StandIn {
            name,
            card,
            pins,
            reason,
        } => {
            models_needed.insert(card);
            ResolvedModel {
                name: Ok(name),
                pins: Some(pins),
                stand_in: Some(because(format!("simulated as a {reason}"))),
                library: None,
            }
        }
        ModelMatch::LeftOut { reason } => ResolvedModel {
            name: Err(because(reason)),
            pins: None,
            stand_in: None,
            library: None,
        },
    })
}

enum LibraryCard {
    /// A call of a subcircuit, and what is uncertain about it.
    Call { card: String, note: Option<String> },
    /// A single device, which goes by the functions of its pins.
    Device,
}

/// Call of a subcircuit from a library, with its pins as `Sim.Pins` of KiCad assigns them.
#[allow(clippy::too_many_arguments)]
fn library_card(
    doc: &SchematicDocument,
    comp: &SchematicComponent,
    class: ComponentClass,
    net_map: &HashMap<String, String>,
    safe_ref: &str,
    (library, part): &(Arc<Library>, String),
    probe_pin: Option<PinId>,
    whole_parts: &mut BTreeSet<String>,
) -> Result<LibraryCard, String> {
    let Some((required, optional)) = library.pins(part) else {
        return Ok(LibraryCard::Device);
    };
    // All units of a chip, for its supply may be drawn as one of its own.
    let siblings: Vec<(&SchematicComponent, &probio_kicad::PlacedPin)> = doc
        .components
        .iter()
        .filter(|c| c.part == comp.part)
        .flat_map(|c| c.pins.iter().map(move |p| (c, p)))
        .filter_map(|(c, p)| Some((c, doc.pins.get(p.0 as usize)?)))
        .collect();
    let node = |pin: &probio_kicad::PlacedPin| {
        if probe_pin == Some(pin.id) {
            return LOOP_PIN_NODE.to_string();
        }
        pin.net
            .and_then(|n| doc.nets.get(n.0 as usize))
            .and_then(|n| net_map.get(&n.name))
            .cloned()
            .unwrap_or_else(|| {
                format!(
                    "nc_{}_{}",
                    sanitize_node_name(&comp.reference),
                    sanitize_node_name(&pin.number)
                )
            })
    };
    let all: Vec<&String> = required.iter().chain(&optional).collect();
    let mut nodes: Vec<Option<String>> = vec![None; all.len()];
    let mut note = None;
    let place = |name: &str| {
        all.iter()
            .position(|p| p.eq_ignore_ascii_case(name))
            .or_else(|| {
                name.parse::<usize>()
                    .ok()?
                    .checked_sub(1)
                    .filter(|i| *i < all.len())
            })
    };
    let own = |c: &SchematicComponent| c.id == comp.id;
    let mut whole = false;
    let stated = comp
        .prop("Sim.Pins")
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(stated) = stated {
        for (symbol, model) in stated.split_whitespace().filter_map(|t| t.split_once('=')) {
            if model == "~" {
                continue;
            }
            let at = place(model).ok_or(format!(
                "its `Sim.Pins` name `{model}`, which {part} does not have"
            ))?;
            let (unit, pin) = siblings
                .iter()
                .find(|(_, p)| p.number == symbol)
                .ok_or(format!(
                    "its `Sim.Pins` name pin {symbol}, which its symbol does not have"
                ))?;
            whole |= !own(unit);
            nodes[at] = Some(node(pin));
        }
    } else {
        // Pins with the same name on both sides need no assignment.
        let bare = |s: &str| s.replace(['~', '{', '}'], "").trim().to_ascii_uppercase();
        for (at, name) in all.iter().enumerate() {
            let mut same = siblings.iter().filter(|(_, p)| bare(&p.name) == bare(name));
            if let Some((unit, pin)) = same.next() {
                let first = node(pin);
                if same.all(|(_, p)| node(p) == first) {
                    whole |= !own(unit);
                    nodes[at] = Some(first);
                }
            }
        }
        if nodes[..required.len()].iter().any(Option::is_none) {
            whole = false;
            let mut ordered = component_pin_nodes(doc, comp, net_map, probe_pin);
            let amp = matches!(class, ComponentClass::OpAmp | ComponentClass::Comparator);
            if amp && required.len() == 5 && ordered.len() != 5 {
                ordered = merge_opamp_5_nodes(doc, comp, net_map, &ordered, probe_pin);
            }
            if ordered.len() != required.len() {
                return Err(format!(
                    "its pins are not assigned to the {} of the model ({}). Set them with File › Import Model Library",
                    required.len(),
                    required.join(" ")
                ));
            }
            nodes = ordered.into_iter().map(Some).collect();
            nodes.resize(all.len(), None);
            note = Some(format!(
                "its pins were taken in the order {} of the model, which nothing confirms",
                required.join(" ")
            ));
        }
    }
    if whole && !whole_parts.insert(comp.part.clone()) {
        return Ok(LibraryCard::Call {
            card: format!("* {} is part of the model of {}", comp.reference, comp.part),
            note: None,
        });
    }
    let full = nodes[required.len()..].iter().any(Option::is_some);
    let count = if full { all.len() } else { required.len() };
    let nodes: Vec<String> = nodes[..count]
        .iter()
        .enumerate()
        .map(|(i, n)| {
            n.clone()
                .unwrap_or_else(|| format!("nc_{safe_ref}_{}", sanitize_node_name(all[i])))
        })
        .collect();
    let mut card = format!(
        "{} {} {}",
        ensure_prefix(safe_ref, 'X'),
        nodes.join(" "),
        library.called(part, full)
    );
    let known = library.params(part);
    for (name, value) in sim_params(comp.prop("Sim.Params").unwrap_or("")) {
        if known.contains(&name.to_ascii_lowercase()) {
            let value = sanitize_spice_token(&value).map_err(|e| e.to_string())?;
            let _ = write!(card, " {}={value}", sanitize_node_name(&name));
        }
    }
    Ok(LibraryCard::Call { card, note })
}

/// SPICE line for a semiconductor or subcircuit, or why its pins don't fit the model.
#[allow(clippy::too_many_arguments)]
fn device_card(
    doc: &SchematicDocument,
    comp: &SchematicComponent,
    class: ComponentClass,
    net_map: &HashMap<String, String>,
    nodes: &[String],
    safe_ref: &str,
    model: &str,
    model_pins: Option<usize>,
    probe_pin: Option<PinId>,
) -> Result<String, String> {
    let needs = |n: usize| {
        if nodes.len() >= n {
            Ok(())
        } else {
            Err(format!("needs {n} connected pins, has {}", nodes.len()))
        }
    };
    let three = |prefix| {
        needs(3)?;
        let elem = ensure_prefix(safe_ref, prefix);
        Ok(format!("{elem} {} {} {}", nodes[0], nodes[1], nodes[2]))
    };
    match class {
        ComponentClass::Diode | ComponentClass::Zener | ComponentClass::Led => {
            let elem = ensure_prefix(safe_ref, 'D');
            Ok(format!("{elem} {} {} {model}", nodes[0], nodes[1]))
        }
        // One with resistors at its base is a circuit of its own.
        ComponentClass::Bjt if model.starts_with("BRT_") => {
            three('X').map(|card| format!("{card} {model}"))
        }
        ComponentClass::Bjt => three('Q').map(|card| format!("{card} {model}")),
        ComponentClass::Jfet => three('J').map(|card| format!("{card} {model}")),
        ComponentClass::Mosfet => {
            // D G S B, with the bulk tied to the source on 3-pin parts
            three('M').map(|card| format!("{card} {} {model}", nodes.get(3).unwrap_or(&nodes[2])))
        }
        // Its makers don't agree on which pin is which.
        ComponentClass::Subcircuit
            if model == "TL431"
                && !comp
                    .pins
                    .iter()
                    .filter_map(|p| doc.pins.get(p.0 as usize))
                    .any(|p| p.name.trim().eq_ignore_ascii_case("REF")) =>
        {
            Err("its symbol does not mark the REF pin".to_string())
        }
        _ => {
            let elem = ensure_prefix(safe_ref, 'X');
            let is_amp = matches!(class, ComponentClass::OpAmp | ComponentClass::Comparator);
            match model_pins {
                Some(5) if is_amp && nodes.len() != 5 => {
                    // One unit of a multi-unit chip: its supply pins are on a sibling unit.
                    let merged = merge_opamp_5_nodes(doc, comp, net_map, nodes, probe_pin);
                    if merged[2] == merged[3] {
                        return Err("its supply pins are not connected".to_string());
                    }
                    Ok(format!("{elem} {} {model}", merged.join(" ")))
                }
                Some(3) if class == ComponentClass::Regulator => {
                    needs(3)?;
                    let three = nodes[..3].join(" ");
                    if !model.starts_with("REG_") {
                        return Ok(format!("{elem} {three} {model}"));
                    }
                    // Without an enable pin, or with an open one, it is on.
                    let pins = parts::pins(doc, comp, net_map);
                    let enable = parts::find(
                        &pins,
                        &[
                            "EN", "SHDN", "ON", "CE", "ON/OFF", "SHUTDOWN", "SD", "ENABLE",
                        ],
                    )
                    .filter(|p| p.net.is_some());
                    let (enable, way) = match enable {
                        // `SHDN` with a line over it is on when high, as `EN` is.
                        Some(p) => {
                            let stops = p.name.starts_with('S');
                            (p.node.as_str(), if p.low == stops { 1 } else { -1 })
                        }
                        None => (nodes[0].as_str(), 1),
                    };
                    Ok(format!("{elem} {three} {enable} {model} pol={way}"))
                }
                Some(n) if n != nodes.len() => Err(format!(
                    "it has {} pins but the built-in {model} model has {n}",
                    nodes.len()
                )),
                _ => Ok(format!("{elem} {} {model}", nodes.join(" "))),
            }
        }
    }
}

/// Resolve a component's `PinId`s in exact SPICE node order (`[D, G, S]` for MOSFET, `[C, B, E]`
/// for BJT, `[A, K]` for Diode/Zener/LED, `[IN+, IN-, VCC, VEE, OUT]` for OpAmp, etc.)!
///
/// Priority order:
/// 1. Explicit KiCad `Sim.Pins` (`"1=D 2=G 3=S"`, `"1=A 2=K"`, `"1=2 2=1"`) or `Spice_Node_Sequence`.
/// 2. Semantic KiCad pin names (`D`/`G`/`S`, `C`/`B`/`E`, `A`/`K`, `+`/`-`/`V+`/`V-`/`OUT`).
/// 3. Standard KiCad library symbol pinout conventions (`Device:D` is `1=K, 2=A`; `Q_NMOS_GDS` is `1=G, 2=D, 3=S`).
/// 4. Numeric pin number order.
#[must_use]
pub fn resolve_ordered_pin_ids(doc: &SchematicDocument, comp: &SchematicComponent) -> Vec<PinId> {
    let placed: Vec<&probio_kicad::PlacedPin> = comp
        .pins
        .iter()
        .filter_map(|pid| doc.pins.get(pid.0 as usize))
        .collect();
    if placed.is_empty() {
        return Vec::new();
    }

    let class = ComponentClass::classify(comp);

    // 1. Honor KiCad `Sim.Pins`
    if let Some(sim_pins) = comp
        .prop("Sim.Pins")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let mut mapped: Vec<(usize, PinId)> = Vec::new();
        for tok in sim_pins.split_whitespace() {
            if let Some((lhs, rhs)) = tok.split_once('=') {
                // KiCad writes `<pin of the symbol>=<pin of the model>`, the latter by its place or
                // its function: `1=2 2=1`, `1=G 2=D 3=S`.
                if rhs == "~" {
                    continue; // stated to be open
                }
                let slot = rhs.parse().ok().or_else(|| spice_role_slot(class, rhs));
                if let (Some(pin), Some(slot)) = (placed.iter().find(|p| p.number == lhs), slot) {
                    mapped.push((slot, pin.id));
                }
            }
        }
        if mapped.len() >= 2 {
            mapped.sort_by_key(|(slot, _)| *slot);
            return mapped.into_iter().map(|(_, pid)| pid).collect();
        }
    }

    // 1b. Legacy KiCad `Spice_Node_Sequence` (space-separated KiCad pin numbers in SPICE order, e.g. `"2 1 3"`)
    if let Some(seq) = comp
        .prop("Spice_Node_Sequence")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let mapped: Vec<PinId> = seq
            .split_whitespace()
            .filter_map(|pnum| placed.iter().find(|p| p.number == pnum).map(|p| p.id))
            .collect();
        if mapped.len() >= 2 {
            return mapped;
        }
    }

    // 2. Semantic KiCad pin name matching (`D`/`G`/`S`, `C`/`B`/`E`, `A`/`K`, `IN+`/`IN-`/`VCC`/`VEE`/`OUT`)
    let mut by_name: Vec<(usize, PinId)> = placed
        .iter()
        .filter_map(|p| spice_role_slot(class, &p.name).map(|slot| (slot, p.id)))
        .collect();
    by_name.sort_by_key(|(slot, _)| *slot);
    let roles = by_name
        .iter()
        .map(|(slot, _)| slot)
        .collect::<BTreeSet<_>>()
        .len();
    if by_name.len() == placed.len()
        || (matches!(
            class,
            ComponentClass::Mosfet | ComponentClass::Bjt | ComponentClass::Jfet
        ) && roles >= 3)
        || (class == ComponentClass::Regulator && roles == 3)
        || (matches!(
            class,
            ComponentClass::Diode | ComponentClass::Zener | ComponentClass::Led
        ) && by_name.len() == 2)
    {
        // A power transistor has several pins for its drain; one of them is enough.
        by_name.dedup_by_key(|(slot, _)| *slot);
        if by_name.len() >= 2 {
            return by_name.into_iter().map(|(_, pid)| pid).collect();
        }
    }

    // 3. Standard KiCad `lib_id` pinout suffix conventions (e.g. `Q_NMOS_GDS`, `Q_NPN_BCE`, `Device:D`)
    let lib_up = comp.lib_id.to_ascii_uppercase();
    if matches!(class, ComponentClass::Mosfet | ComponentClass::Jfet) && placed.len() >= 3 {
        if let Some(suffix) = lib_up.rsplit('_').next() {
            if suffix.len() == 3
                && suffix.contains('D')
                && suffix.contains('G')
                && suffix.contains('S')
            {
                let mut num_sorted = placed.clone();
                num_sorted.sort_by_key(|p| p.number.parse::<usize>().unwrap_or(999));
                let pos_of = |ch: char| suffix.find(ch);
                if let (Some(di), Some(gi), Some(si)) = (pos_of('D'), pos_of('G'), pos_of('S')) {
                    let mut out = vec![num_sorted[di].id, num_sorted[gi].id, num_sorted[si].id];
                    if let Some(fourth) = num_sorted.get(3) {
                        out.push(fourth.id);
                    }
                    return out;
                }
            }
        }
    }
    if class == ComponentClass::Bjt && placed.len() >= 3 {
        if let Some(suffix) = lib_up.rsplit('_').next() {
            if suffix.len() == 3
                && suffix.contains('C')
                && suffix.contains('B')
                && suffix.contains('E')
            {
                let mut num_sorted = placed.clone();
                num_sorted.sort_by_key(|p| p.number.parse::<usize>().unwrap_or(999));
                let pos_of = |ch: char| suffix.find(ch);
                if let (Some(ci), Some(bi), Some(ei)) = (pos_of('C'), pos_of('B'), pos_of('E')) {
                    return vec![num_sorted[ci].id, num_sorted[bi].id, num_sorted[ei].id];
                }
            }
        }
    }

    // 3b. The pins of the model by name: a TL431 comes as K-REF-A and as REF-A-K.
    if class == ComponentClass::Subcircuit {
        if let Some(model) = probio_kicad::find_curated_model(&comp.value) {
            let same = |pin: &str, wanted: &str| {
                let pin = pin.trim().to_ascii_uppercase();
                pin == wanted
                    || (pin == "A" && wanted == "ANODE")
                    || (pin == "K" && wanted == "CATHODE")
            };
            let ordered: Option<Vec<PinId>> = model
                .pins
                .iter()
                .map(|w| placed.iter().find(|p| same(&p.name, w)).map(|p| p.id))
                .collect();
            if let Some(ordered) = ordered {
                return ordered;
            }
        }
    }

    // 3c. Symbols without pin names: the order the package has.
    let unnamed = placed.iter().all(|p| {
        let name = p.name.trim();
        name.is_empty() || name == "~" || name == p.number
    });
    let numbered = |order: &[&str]| -> Option<Vec<PinId>> {
        order
            .iter()
            .map(|n| placed.iter().find(|p| p.number == *n).map(|p| p.id))
            .collect()
    };
    let order: &[&str] = match (class, placed.len()) {
        // Pin 1 is the end with the stripe.
        (ComponentClass::Diode | ComponentClass::Zener | ComponentClass::Led, 2) => &["2", "1"],
        (ComponentClass::Mosfet, 3) => {
            let package = comp.prop("Footprint").unwrap_or("").to_ascii_uppercase();
            if package.contains("TO-2") || package.contains("TO2") {
                &["2", "1", "3"]
            } else {
                &["3", "1", "2"]
            }
        }
        _ => &[],
    };
    if unnamed && !order.is_empty() {
        if let Some(pins) = numbered(order) {
            return pins;
        }
    }

    // 4. Default: numeric pin order
    let mut ordered: Vec<(usize, PinId)> = placed
        .iter()
        .enumerate()
        .map(|(idx, p)| (p.number.parse::<usize>().unwrap_or(idx + 100), p.id))
        .collect();
    ordered.sort_by_key(|(rank, _)| *rank);
    ordered.into_iter().map(|(_, pid)| pid).collect()
}

fn spice_role_slot(class: ComponentClass, raw_name: &str) -> Option<usize> {
    let mut n = raw_name.trim().to_ascii_uppercase();
    // `D1`, `B2`: one of the transistors of a double one.
    if matches!(
        class,
        ComponentClass::Mosfet | ComponentClass::Jfet | ComponentClass::Bjt
    ) && n.len() == 2
    {
        n = n.trim_end_matches(['1', '2']).to_string();
    }
    match class {
        ComponentClass::Diode | ComponentClass::Zener | ComponentClass::Led => match n.as_str() {
            "A" | "ANODE" | "+" => Some(1),
            "K" | "C" | "CATHODE" | "-" => Some(2),
            _ => None,
        },
        ComponentClass::Mosfet | ComponentClass::Jfet => match n.as_str() {
            "D" | "DRAIN" => Some(1),
            "G" | "GATE" => Some(2),
            "S" | "SOURCE" => Some(3),
            "B" | "BULK" | "SUB" => Some(4),
            _ => None,
        },
        ComponentClass::Bjt => match n.as_str() {
            "C" | "COLLECTOR" => Some(1),
            "B" | "BASE" => Some(2),
            "E" | "EMITTER" => Some(3),
            _ => None,
        },
        ComponentClass::OpAmp | ComponentClass::Comparator => match n.as_str() {
            "+" | "IN+" | "INP" | "VP" | "NONINV" => Some(1),
            "-" | "IN-" | "INN" | "VN" | "INV" => Some(2),
            "V+" | "VCC" | "VDD" | "VS+" => Some(3),
            "V-" | "VEE" | "VSS" | "VS-" | "GND" => Some(4),
            // KiCad gives the output no name: `~` in older libraries, nothing in newer ones.
            "OUT" | "O" | "VO" | "VOUT" | "~" | "" => Some(5),
            _ => None,
        },
        ComponentClass::Regulator => match n.as_str() {
            "IN" | "VI" | "VIN" => Some(1),
            "GND" | "ADJ" | "COM" | "VSS" => Some(2),
            "OUT" | "VO" | "VOUT" => Some(3),
            _ => None,
        },
        ComponentClass::Source => match n.as_str() {
            "+" | "POS" | "P" => Some(1),
            "-" | "NEG" | "N" => Some(2),
            _ => None,
        },
        _ => None,
    }
}

fn component_pin_nodes(
    doc: &SchematicDocument,
    comp: &SchematicComponent,
    net_map: &HashMap<String, String>,
    probe_pin: Option<PinId>,
) -> Vec<String> {
    resolve_ordered_pin_ids(doc, comp)
        .into_iter()
        .filter_map(|pid| doc.pins.get(pid.0 as usize))
        .map(|pin| {
            if probe_pin == Some(pin.id) {
                return LOOP_PIN_NODE.to_string();
            }
            pin.net
                .and_then(|nid| doc.nets.get(nid.0 as usize))
                .and_then(|n| net_map.get(&n.name))
                .cloned()
                .unwrap_or_else(|| {
                    format!("nc_{}_{}", sanitize_node_name(&comp.reference), pin.number)
                })
        })
        .collect()
}

/// A source with KiCad's own settings, as KiCad writes it in its netlist.
fn kicad_source_spec(s: &SourceSettings, is_ac_source: bool) -> String {
    let mut parts = Vec::new();
    if let Some(dc) = &s.dc {
        parts.push(format!("dc {dc}"));
    } else if s.wave.is_none() {
        parts.push("dc 0".to_string());
    }
    if let Some((size, phase)) = &s.ac {
        parts.push(format!("ac {size} {}", phase.as_deref().unwrap_or("0")));
    } else if is_ac_source {
        parts.push("ac 1".to_string());
    }
    parts.extend(s.wave.clone());
    parts.join(" ")
}

enum KicadDevice {
    Line(String),
    /// KiCad's fields don't fully describe it: look for a model instead.
    NotDescribed,
}

/// A part that KiCad's fields describe completely, without a model file.
fn kicad_device(
    comp: &SchematicComponent,
    nodes: &[String],
    safe_ref: &str,
    net_map: &HashMap<String, String>,
    models_needed: &mut BTreeSet<String>,
) -> Result<KicadDevice, DeckError> {
    let device = comp
        .prop("Sim.Device")
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let kind = comp
        .prop("Sim.Type")
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let params = sim_params(comp.prop("Sim.Params").unwrap_or(""));
    let get = |key: &str| params.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    let model = format!("KC_{safe_ref}");

    if let Some(letter) = raw_spice_letter(comp) {
        let Some(text) = get("model").filter(|t| !t.is_empty()) else {
            return Ok(KicadDevice::NotDescribed);
        };
        let elem = ensure_prefix(safe_ref, letter);
        let text = sanitize_spice_token(&rename_voltages(text, net_map))?;
        return Ok(KicadDevice::Line(format!(
            "{elem} {} {text}",
            nodes.join(" ")
        )));
    }
    if device == "SW" && kind == "V" && nodes.len() == 4 {
        let list: Vec<String> = [
            ("vt", "thr"),
            ("vh", "his"),
            ("ron", "ron"),
            ("roff", "roff"),
        ]
        .iter()
        .filter_map(|(spice, kicad)| Some(format!("{spice}={}", get(kicad)?)))
        .collect();
        let card = format!(".model {model} SW({})", list.join(" "));
        models_needed.insert(sanitize_spice_token(&card)?);
        let elem = ensure_prefix(safe_ref, 'S');
        return Ok(KicadDevice::Line(format!(
            "{elem} {} {model}",
            nodes.join(" ")
        )));
    }
    if device == "TLINE" && nodes.len() == 4 {
        let num = |key: &str| get(key).and_then(|v| parse_engineering_value(v).ok());
        let line = if let (Some(z0), Some(td)) = (num("z0"), num("td")) {
            let (l, c) = (z0.value * td.value, td.value / z0.value);
            format!("r=0 g=0 l={l:e} c={c:e} len=1")
        } else {
            params
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let card = format!(".model {model} LTRA({line})");
        models_needed.insert(sanitize_spice_token(&card)?);
        let elem = ensure_prefix(safe_ref, 'O');
        return Ok(KicadDevice::Line(format!(
            "{elem} {} {model}",
            nodes.join(" ")
        )));
    }
    let needs = if device == "D" { 2 } else { 3 };
    if let Some(card) = model_from_params(comp, &model).filter(|_| nodes.len() >= needs) {
        models_needed.insert(sanitize_spice_token(&card)?);
        let letter = match device.as_str() {
            "D" => 'D',
            "NPN" | "PNP" => 'Q',
            "NJFET" | "PJFET" => 'J',
            _ => 'M',
        };
        let elem = ensure_prefix(safe_ref, letter);
        let mut pins = nodes[..needs].to_vec();
        if letter == 'M' && kind != "VDMOS" {
            // The body, tied to the source unless it has a pin of its own.
            pins.push(nodes.get(3).unwrap_or(&nodes[2]).clone());
        }
        return Ok(KicadDevice::Line(format!(
            "{elem} {} {model}",
            pins.join(" ")
        )));
    }
    Ok(KicadDevice::NotDescribed)
}

/// Point `v(net)` in a formula at the names the nets have in the netlist.
fn rename_voltages(text: &str, net_map: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.to_ascii_lowercase().find("v(") {
        let (before, call) = rest.split_at(at + 2);
        out.push_str(before);
        let Some((args, after)) = call.split_once(')') else {
            rest = call;
            break;
        };
        let names: Vec<String> = args
            .split(',')
            .map(|arg| {
                let name = arg.trim();
                net_map
                    .get(name)
                    .or_else(|| net_map.get(name.trim_start_matches('/')))
                    .or_else(|| net_map.get(&format!("/{name}")))
                    .cloned()
                    .unwrap_or_else(|| name.to_string())
            })
            .collect();
        out.push_str(&names.join(","));
        out.push(')');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn build_source_spec(
    val: &str,
    sim_params: &str,
    sim_type: Option<&str>,
    needs_ac_stimulus: bool,
) -> String {
    let v_up = val.to_ascii_uppercase();
    // 1. KiCad 8/9 `Simulation_SPICE:VSOURCE` / `VPULSE` / `VSIN` `Sim.Params` key-value syntax!
    if !sim_params.is_empty() && sim_params.contains('=') {
        if let Some(parsed_spec) = parse_kicad_source_sim_params(sim_params, needs_ac_stimulus) {
            return parsed_spec;
        }
    }

    if v_up.starts_with("PULSE") {
        if needs_ac_stimulus {
            let dc_bias = extract_pulse_mid_bias(val).unwrap_or(0.0);
            return format!("dc {dc_bias:e} ac 1");
        }
        return val.to_string();
    }
    if v_up.starts_with("SIN") {
        if needs_ac_stimulus {
            // For SIN(vo va freq ...), DC bias is `vo` (first arg), NOT `(vo+va)/2`!
            let dc_bias = extract_first_paren_arg(val).unwrap_or(0.0);
            return format!("dc {dc_bias:e} ac 1");
        }
        return val.to_string();
    }
    if v_up.starts_with("PWL") {
        if needs_ac_stimulus {
            let dc_bias = extract_pwl_initial_bias(val).unwrap_or(0.0);
            return format!("dc {dc_bias:e} ac 1");
        }
        return val.to_string();
    }
    if v_up.starts_with("DC ") || v_up.contains("AC ") {
        if needs_ac_stimulus && !v_up.contains("AC ") {
            return format!("{val} ac 1");
        }
        return val.to_string();
    }
    if sim_type.is_some_and(|t| t.eq_ignore_ascii_case("PULSE")) && !sim_params.is_empty() {
        if needs_ac_stimulus {
            let dc_bias = extract_pulse_mid_bias(&format!("PULSE({sim_params})")).unwrap_or(0.0);
            return format!("dc {dc_bias:e} ac 1");
        }
        return format!("PULSE({sim_params})");
    }
    if let Ok(p) = parse_engineering_value(val) {
        if needs_ac_stimulus {
            return format!("dc {:e} ac 1", p.value);
        }
        return format!("dc {:e}", p.value);
    }
    if !sim_params.is_empty() {
        return sim_params.to_string();
    }
    if needs_ac_stimulus {
        "dc 0 ac 1".to_string()
    } else {
        "dc 0".to_string()
    }
}

/// Phase-shift `SIN`, `PULSE`, or `PWL` source specs by `t_off` seconds so consecutive rolling
/// live `libngspice` chunks continue seamlessly forward in time without repeating `t = 0`.
/// Handles transient functions embedded after `DC <v> AC <m>` prefixes (KiCad `VPULSE` values).
fn shift_source_spec_for_time_offset(spec: &str, t_off: f64, chunk_stop_s: f64) -> String {
    let up = spec.to_ascii_uppercase();
    let Some(start) = ["PULSE(", "SIN(", "PWL("]
        .iter()
        .filter_map(|kw| up.find(kw))
        .min()
    else {
        return spec.to_string();
    };
    let Some(close_rel) = spec[start..].find(')') else {
        return spec.to_string();
    };
    let end = start + close_rel + 1;
    let shifted = shift_transient_function(&spec[start..end], t_off, chunk_stop_s);
    format!("{}{}{}", &spec[..start], shifted, &spec[end..])
}

fn shift_transient_function(spec: &str, t_off: f64, chunk_stop_s: f64) -> String {
    let up = spec.trim().to_ascii_uppercase();
    let Some(inner) = spec.split('(').nth(1).and_then(|s| s.split(')').next()) else {
        return spec.to_string();
    };
    let nums: Vec<f64> = inner
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|t| parse_engineering_value(t).ok().map(|p| p.value))
        .collect();

    if up.starts_with("SIN") && nums.len() >= 3 {
        let vo = nums[0];
        let va = nums[1];
        let freq = nums[2];
        let td = nums.get(3).copied().unwrap_or(0.0);
        let theta = nums.get(4).copied().unwrap_or(0.0);
        let phase_deg = nums.get(5).copied().unwrap_or(0.0);
        if t_off < td {
            let td_rem = (td - t_off).max(0.0);
            return format!("SIN({vo:e} {va:e} {freq:e} {td_rem:e} {theta:e} {phase_deg:.6})");
        }
        let dt = t_off - td;
        let phase_new = (phase_deg + 360.0 * freq * dt).rem_euclid(360.0);
        let va_new = if theta > 0.0 {
            va * (-theta * dt).exp()
        } else {
            va
        };
        return format!("SIN({vo:e} {va_new:e} {freq:e} 0 {theta:e} {phase_new:.6})");
    }

    if up.starts_with("PULSE") && nums.len() >= 2 {
        let v1 = nums[0];
        let v2 = nums[1];
        let td = nums.get(2).copied().unwrap_or(0.0);
        let tr = nums.get(3).copied().unwrap_or(1e-9).max(1e-12);
        let tf = nums.get(4).copied().unwrap_or(1e-9).max(1e-12);
        let pw = nums.get(5).copied().unwrap_or(1e9).max(0.0);
        let per = nums
            .get(6)
            .copied()
            .unwrap_or(1e12)
            .max(tr + pw + tf + 1e-12);

        let count = nums
            .get(7)
            .copied()
            .filter(|n| *n > 0.0)
            .unwrap_or(f64::INFINITY);

        let eval_pulse = |t: f64| -> f64 {
            if t < td || (t - td) / per >= count {
                return v1;
            }
            let u = (t - td).rem_euclid(per);
            if u < tr {
                v1 + (v2 - v1) * (u / tr)
            } else if u < tr + pw {
                v2
            } else if u < tr + pw + tf {
                v2 + (v1 - v2) * ((u - tr - pw) / tf)
            } else {
                v1
            }
        };

        let span = chunk_stop_s.max(1e-9) * 1.05;
        let t_end = t_off + span;
        let mut pts: Vec<(f64, f64)> = vec![(0.0, eval_pulse(t_off))];
        let k_start = if t_off > td {
            ((t_off - td) / per).floor().max(0.0)
        } else {
            0.0
        };
        for step_k in 0..80_u32 {
            let base = td + (k_start + f64::from(step_k)) * per;
            if base > t_end {
                break;
            }
            for c in [base, base + tr, base + tr + pw, base + tr + pw + tf] {
                if c > t_off + 1e-15 && c < t_end - 1e-15 {
                    let rel = c - t_off;
                    if pts.last().map_or(true, |(lt, _)| rel > *lt + 1e-15) {
                        pts.push((rel, eval_pulse(c)));
                    }
                }
            }
        }
        pts.push((span, eval_pulse(t_end)));
        let mut pwl = String::from("PWL(");
        for (i, (t, v)) in pts.iter().enumerate() {
            if i > 0 {
                pwl.push(' ');
            }
            let _ = write!(pwl, "{t:e} {v:e}");
        }
        pwl.push(')');
        return pwl;
    }

    if up.starts_with("PWL") && nums.len() >= 4 {
        let pairs: Vec<(f64, f64)> = nums.chunks_exact(2).map(|c| (c[0], c[1])).collect();
        let eval_pwl = |t: f64| -> f64 {
            if t <= pairs[0].0 {
                return pairs[0].1;
            }
            for w in pairs.windows(2) {
                if t <= w[1].0 {
                    let dt = (w[1].0 - w[0].0).max(1e-15);
                    let f = ((t - w[0].0) / dt).clamp(0.0, 1.0);
                    return w[0].1 + (w[1].1 - w[0].1) * f;
                }
            }
            pairs.last().map_or(0.0, |p| p.1)
        };
        let mut pts = vec![(0.0, eval_pwl(t_off))];
        for &(t, v) in &pairs {
            if t > t_off + 1e-15 {
                pts.push((t - t_off, v));
            }
        }
        if pts.len() == 1 {
            pts.push((chunk_stop_s.max(1e-9), pts[0].1));
        }
        let mut pwl = String::from("PWL(");
        for (i, (t, v)) in pts.iter().enumerate() {
            if i > 0 {
                pwl.push(' ');
            }
            let _ = write!(pwl, "{t:e} {v:e}");
        }
        pwl.push(')');
        return pwl;
    }

    spec.to_string()
}

fn parse_kicad_source_sim_params(sim_params: &str, needs_ac_stimulus: bool) -> Option<String> {
    let mut kv: HashMap<String, String> = HashMap::new();
    for tok in sim_params.split_whitespace() {
        if let Some((k, v)) = tok.split_once('=') {
            kv.insert(
                k.to_ascii_lowercase(),
                v.trim_matches('"').trim_matches('\'').to_string(),
            );
        }
    }
    let kind = kv
        .get("type")
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let ac_mag = kv
        .get("ac")
        .and_then(|s| parse_engineering_value(s).ok().map(|p| p.value));
    match kind.as_str() {
        "dc" => {
            let dc = kv
                .get("dc")
                .or_else(|| kv.get("v"))
                .and_then(|s| parse_engineering_value(s).ok().map(|p| p.value))
                .unwrap_or(0.0);
            if needs_ac_stimulus || ac_mag.is_some() {
                Some(format!("dc {dc:e} ac {:e}", ac_mag.unwrap_or(1.0)))
            } else {
                Some(format!("dc {dc:e}"))
            }
        }
        "pulse" => {
            let v1 = kv
                .get("v1")
                .or_else(|| kv.get("val1"))
                .map_or("0", String::as_str);
            let v2 = kv
                .get("v2")
                .or_else(|| kv.get("val2"))
                .map_or("5", String::as_str);
            if needs_ac_stimulus {
                let n1 = parse_engineering_value(v1).map_or(0.0, |p| p.value);
                let n2 = parse_engineering_value(v2).map_or(0.0, |p| p.value);
                return Some(format!(
                    "dc {:e} ac {:e}",
                    0.5 * (n1 + n2),
                    ac_mag.unwrap_or(1.0)
                ));
            }
            let td = kv.get("td").map_or("0", String::as_str);
            let tr = kv.get("tr").map_or("10n", String::as_str);
            let tf = kv.get("tf").map_or("10n", String::as_str);
            let pw = kv.get("pw").map_or("500u", String::as_str);
            let per = kv.get("per").map_or("1m", String::as_str);
            Some(format!("PULSE({v1} {v2} {td} {tr} {tf} {pw} {per})"))
        }
        "sin" => {
            let vo = kv
                .get("vo")
                .or_else(|| kv.get("dc"))
                .map_or("0", String::as_str);
            let va = kv
                .get("va")
                .or_else(|| kv.get("amp"))
                .map_or("1", String::as_str);
            if needs_ac_stimulus {
                let n0 = parse_engineering_value(vo).map_or(0.0, |p| p.value);
                return Some(format!("dc {n0:e} ac {:e}", ac_mag.unwrap_or(1.0)));
            }
            let freq = kv
                .get("freq")
                .or_else(|| kv.get("f"))
                .map_or("1k", String::as_str);
            Some(format!("SIN({vo} {va} {freq})"))
        }
        _ => {
            if let Some(dc_s) = kv.get("dc") {
                if let Ok(p) = parse_engineering_value(dc_s) {
                    if needs_ac_stimulus || ac_mag.is_some() {
                        return Some(format!("dc {:e} ac {:e}", p.value, ac_mag.unwrap_or(1.0)));
                    }
                    return Some(format!("dc {:e}", p.value));
                }
            }
            if let Some(ac) = ac_mag {
                return Some(format!("dc 0 ac {ac:e}"));
            }
            None
        }
    }
}

fn extract_first_paren_arg(spec: &str) -> Option<f64> {
    let inner = spec.split('(').nth(1)?.split(')').next()?;
    let tok = inner.split_whitespace().next()?;
    parse_engineering_value(tok).ok().map(|p| p.value)
}

fn extract_pwl_initial_bias(spec: &str) -> Option<f64> {
    let inner = spec.split('(').nth(1)?.split(')').next()?;
    let mut it = inner.split_whitespace();
    let _t0 = it.next()?;
    let v0 = it.next()?;
    parse_engineering_value(v0).ok().map(|p| p.value)
}

fn extract_pulse_mid_bias(pulse_str: &str) -> Option<f64> {
    let inner = pulse_str.split('(').nth(1)?.split(')').next()?;
    let nums: Vec<f64> = inner
        .split_whitespace()
        .take(2)
        .filter_map(|t| parse_engineering_value(t).ok().map(|p| p.value))
        .collect();
    if nums.len() == 2 {
        Some((nums[0] + nums[1]) * 0.5)
    } else {
        None
    }
}

fn ensure_prefix(name: &str, prefix: char) -> String {
    if name
        .chars()
        .next()
        .is_some_and(|c| c.eq_ignore_ascii_case(&prefix))
    {
        name.to_string()
    } else {
        format!("{prefix}_{name}")
    }
}

#[cfg(test)]
mod rolling_offset_tests {
    use super::shift_source_spec_for_time_offset;

    fn pwl_value_at(spec: &str, t: f64) -> f64 {
        let inner = spec
            .split("PWL(")
            .nth(1)
            .and_then(|s| s.split(')').next())
            .expect("PWL body");
        let nums: Vec<f64> = inner
            .split_whitespace()
            .map(|s| s.parse::<f64>().expect("numeric"))
            .collect();
        let pts: Vec<(f64, f64)> = nums.chunks_exact(2).map(|c| (c[0], c[1])).collect();
        for w in pts.windows(2) {
            if t <= w[1].0 {
                let f = (t - w[0].0) / (w[1].0 - w[0].0).max(1e-18);
                return w[0].1 + (w[1].1 - w[0].1) * f.clamp(0.0, 1.0);
            }
        }
        pts.last().map_or(0.0, |p| p.1)
    }

    #[test]
    fn pulse_with_dc_ac_prefix_continues_forward_instead_of_restarting() {
        let spec = "DC 2.5 AC 1 PULSE(0 5 100u 10u 10u 1.5m 3m)";
        // At t_off = 1.0 ms the pulse is HIGH (100u + 10u rise .. 1.61 ms); chunk-local t=0 must be 5 V.
        let shifted = shift_source_spec_for_time_offset(spec, 1.0e-3, 0.5e-3);
        assert!(shifted.starts_with("DC 2.5 AC 1 PWL("), "got {shifted}");
        assert!((pwl_value_at(&shifted, 0.0) - 5.0).abs() < 1e-9);
        // Falling edge at absolute 1.61 ms .. 1.62 ms -> local 0.61 ms is beyond 0.5 ms chunk; still HIGH at end
        assert!((pwl_value_at(&shifted, 0.5e-3) - 5.0).abs() < 1e-9);

        // At t_off = 2.0 ms the pulse is LOW (after falling edge at 1.62 ms, next rise at 3.1 ms)
        let low = shift_source_spec_for_time_offset(spec, 2.0e-3, 0.5e-3);
        assert!(pwl_value_at(&low, 0.0).abs() < 1e-9);
    }

    #[test]
    fn sine_phase_is_advanced_by_offset() {
        let shifted = shift_source_spec_for_time_offset("SIN(0 1 1k)", 0.25e-3, 1e-3);
        // 1 kHz * 0.25 ms = 90 degrees of phase
        let phase: f64 = shifted
            .trim_end_matches(')')
            .split_whitespace()
            .last()
            .and_then(|s| s.parse().ok())
            .expect("phase");
        assert!((phase - 90.0).abs() < 1e-6, "got {shifted}");
    }

    #[test]
    fn dc_only_source_is_untouched() {
        assert_eq!(
            shift_source_spec_for_time_offset("dc 5", 1e-3, 1e-3),
            "dc 5"
        );
    }
}
