//! Noise, DC sweep and loop-gain analyses of a whole schematic.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

use probio_core::dsp::{analyze_bode_stability, BodeStability};
use probio_core::signal::{PlotData, TraceValues};
use probio_core::{ComponentId, Unit};
use probio_kicad::{ComponentClass, SchematicComponent, SchematicDocument};
use serde::{Deserialize, Serialize};

use crate::converters::{is_published, Converter, ConverterGiven, Corner};
use crate::deck::{
    build_spice_deck, sanitize_node_name, AcSweepKind, AnalysisConfig, DeckOptions, GeneratedDeck,
    VirtualBenchElement,
};
use crate::regulators::{feedback_design, pin_name, RegulatorShape, FEEDBACK};
use crate::worker_client::WarmWorkerClient;

const POINTS_PER_DECADE: usize = 40;

fn solve(
    worker: &mut WarmWorkerClient,
    deck: &GeneratedDeck,
    label: &str,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<PlotData>, String> {
    worker
        .run_deck_with_chips_cancellable(
            &deck.spice_deck,
            &probio_mcu::Chips::default(),
            label,
            cancel,
        )
        .map(|(db, ..)| db.plots)
        .map_err(|e| e.to_string())
}

fn node_of(deck: &GeneratedDeck, net: &str) -> Result<String, String> {
    deck.net_map
        .get(net)
        .cloned()
        .ok_or_else(|| format!("net `{net}` is not in this schematic"))
}

fn find_source<'a>(doc: &'a SchematicDocument, name: &str) -> Option<&'a SchematicComponent> {
    doc.components.iter().find(|c| {
        c.reference.eq_ignore_ascii_case(name)
            && ComponentClass::classify(c) == ComponentClass::Source
    })
}

/// References of the voltage and current sources an analysis can use as its input.
#[must_use]
pub fn source_references(doc: &SchematicDocument) -> Vec<String> {
    doc.components
        .iter()
        .filter(|c| ComponentClass::classify(c) == ComponentClass::Source)
        .map(|c| c.reference.clone())
        .collect()
}

/// Name of a signal the user feeds into a net from the bench.
#[must_use]
pub fn bench_signal_name(net: &str) -> String {
    format!("Signal into {net}")
}

/// Name and SPICE element of each signal generator on the bench.
#[must_use]
pub fn bench_signals(bench: &[VirtualBenchElement]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (i, b) in bench.iter().enumerate() {
        if let VirtualBenchElement::VirtualFunctionGen { net_name, .. } = b {
            out.push((bench_signal_name(net_name), format!("V_VFG_{i}")));
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Noise
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NoiseContributor {
    pub reference: String,
    /// RMS noise at the output from this part alone.
    pub output_v: f64,
    /// Share of the total output noise power, 0 to 1.
    pub share: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NoiseResult {
    pub source: String,
    pub freqs_hz: Vec<f64>,
    /// V/√Hz at the output.
    pub output_density: Vec<f64>,
    /// The same noise referred to the input source, in `input_unit`/√Hz.
    pub input_density: Vec<f64>,
    pub input_unit: Unit,
    /// RMS over the swept band.
    pub output_total_v: f64,
    pub input_total: f64,
    /// Largest first.
    pub contributors: Vec<NoiseContributor>,
}

/// Noise at `output_net` between two frequencies, and which parts cause it.
pub fn run_noise(
    worker: &mut WarmWorkerClient,
    doc: &SchematicDocument,
    opts: &DeckOptions,
    output_net: &str,
    source: &str,
    (f_start_hz, f_stop_hz): (f64, f64),
    cancel: Option<&AtomicBool>,
) -> Result<NoiseResult, String> {
    let on_bench = bench_signals(&opts.virtual_bench)
        .into_iter()
        .find_map(|(name, element)| (name == source).then_some(element));
    let src = find_source(doc, source);
    if src.is_none() && on_bench.is_none() {
        return Err(format!(
            "noise needs an input source to refer to; `{source}` is not one"
        ));
    }
    let mut opts = opts.clone();
    opts.inject_ammeters = false;
    opts.ac_source_ref = src.map(|s| s.reference.clone());
    let config = |node: String, element: String| AnalysisConfig::Noise {
        output_node: node,
        input_source: element,
        points_per_dec: POINTS_PER_DECADE,
        f_start_hz,
        f_stop_hz,
    };
    // Names are only known once a deck exists, so build one to look them up.
    let draft =
        build_spice_deck(doc, &AnalysisConfig::OperatingPoint, &opts).map_err(|e| e.to_string())?;
    let node = node_of(&draft, output_net)?;
    let element = on_bench
        .or_else(|| draft.source_elements.get(&src?.reference).cloned())
        .ok_or_else(|| format!("`{source}` is not connected"))?;
    let is_current = element.starts_with(['I', 'i']);
    let deck = build_spice_deck(doc, &config(node, element), &opts).map_err(|e| e.to_string())?;
    let plots = solve(worker, &deck, "noise", cancel)?;

    let real = |name: &str| {
        plots.iter().find_map(|p| {
            p.find_trace(name).map(|t| match &t.values {
                TraceValues::Real(v) => v.clone(),
                TraceValues::Complex(_) => t.values.magnitude(),
            })
        })
    };
    let missing = || "ngspice returned no noise result".to_string();
    let output_density = real("onoise_spectrum").ok_or_else(missing)?;
    let input_density = real("inoise_spectrum").ok_or_else(missing)?;
    let total = |name| real(name).and_then(|v| v.last().copied());
    let output_total_v = total("onoise_total").ok_or_else(missing)?;
    let freqs_hz = plots
        .iter()
        .find(|p| p.find_trace("onoise_spectrum").is_some())
        .map(|p| p.x.clone())
        .ok_or_else(missing)?;

    // ngspice reports each noisy element, some with sub-entries (`onoise_total_q1_rb`). Add up
    // power by the schematic part it belongs to.
    let mut power: HashMap<&str, f64> = HashMap::new();
    let parts: Vec<(&str, String)> = doc
        .components
        .iter()
        .map(|c| {
            (
                c.reference.as_str(),
                sanitize_node_name(&c.reference).to_ascii_lowercase(),
            )
        })
        .collect();
    for trace in plots.iter().flat_map(|p| &p.traces) {
        let name = trace.name.to_ascii_lowercase();
        let Some(element) = name.strip_prefix("onoise_total_") else {
            continue;
        };
        let owner = parts
            .iter()
            .filter(|(_, id)| {
                element.split(['_', '.', '#']).any(|piece| piece == id) || element == id.as_str()
            })
            .max_by_key(|(_, id)| id.len());
        // `<element>` is the element's total; `<element>_<mechanism>` repeats part of it.
        let is_total = owner.is_some_and(|(_, id)| element.ends_with(id.as_str()))
            || !plots.iter().flat_map(|p| &p.traces).any(|t| {
                let other = t.name.to_ascii_lowercase();
                other != "onoise_total" && name.starts_with(&format!("{other}_"))
            });
        if let (Some((reference, _)), true) = (owner, is_total) {
            let v = trace.values.magnitude().last().copied().unwrap_or(0.0);
            *power.entry(reference).or_insert(0.0) += v * v;
        }
    }
    let total_power = (output_total_v * output_total_v).max(f64::MIN_POSITIVE);
    let mut contributors: Vec<_> = power
        .into_iter()
        .filter(|(_, p)| *p > 0.0)
        .map(|(reference, p)| NoiseContributor {
            reference: reference.to_string(),
            output_v: p.sqrt(),
            share: p / total_power,
        })
        .collect();
    contributors.sort_by(|a, b| b.share.total_cmp(&a.share));

    Ok(NoiseResult {
        source: source.to_string(),
        freqs_hz,
        output_density,
        input_density,
        input_unit: if is_current { Unit::Ampere } else { Unit::Volt },
        output_total_v,
        input_total: total("inoise_total").unwrap_or(0.0),
        contributors,
    })
}

// ---------------------------------------------------------------------------------------------
// DC sweep
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind", content = "reference", rename_all = "snake_case")]
pub enum SweepVariable {
    /// Voltage or current of a source.
    Source(String),
    /// Value of a resistor.
    Resistor(String),
    /// Circuit temperature in °C.
    Temperature,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SweepTrace {
    pub name: String,
    pub unit: Unit,
    pub values: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DcSweepResult {
    pub x: Vec<f64>,
    pub x_name: String,
    pub x_unit: Unit,
    pub traces: Vec<SweepTrace>,
}

/// Steady-state voltages of `nets` and currents of `parts` while one quantity changes.
#[allow(clippy::too_many_arguments)]
pub fn run_dc_sweep(
    worker: &mut WarmWorkerClient,
    doc: &SchematicDocument,
    opts: &DeckOptions,
    variable: &SweepVariable,
    (start, stop, points): (f64, f64, usize),
    nets: &[String],
    parts: &[String],
    cancel: Option<&AtomicBool>,
) -> Result<DcSweepResult, String> {
    if !start.is_finite() || !stop.is_finite() || (stop - start).abs() < 1e-15 {
        return Err("the sweep needs two different end values".to_string());
    }
    let steps = u32::try_from(points.clamp(2, 2001) - 1).unwrap_or(2000);
    let step = (stop - start) / f64::from(steps);
    let mut opts = opts.clone();
    opts.inject_ammeters = true;
    let draft =
        build_spice_deck(doc, &AnalysisConfig::OperatingPoint, &opts).map_err(|e| e.to_string())?;

    let (element, x_name, x_unit) = match variable {
        SweepVariable::Source(r) => {
            let el = find_source(doc, r)
                .and_then(|c| draft.source_elements.get(&c.reference))
                .ok_or_else(|| format!("`{r}` is not a connected source"))?;
            let unit = if el.starts_with(['I', 'i']) {
                Unit::Ampere
            } else {
                Unit::Volt
            };
            (el.clone(), r.clone(), unit)
        }
        SweepVariable::Resistor(r) => {
            if start.min(stop) <= 0.0 {
                return Err("a resistor can only be swept over positive values".to_string());
            }
            let el = draft
                .resistor_elements
                .get(r)
                .ok_or_else(|| format!("`{r}` is not a simulated resistor"))?;
            (el.clone(), r.clone(), Unit::Ohm)
        }
        SweepVariable::Temperature => {
            ("temp".to_string(), "Temperature".to_string(), Unit::Celsius)
        }
    };
    let analysis = AnalysisConfig::DcSweep {
        source: element,
        start,
        // ngspice may stop one step short when the last value lands on a rounding error.
        stop: stop + step * 1e-6,
        step,
    };
    let deck = build_spice_deck(doc, &analysis, &opts).map_err(|e| e.to_string())?;
    let plot = solve(worker, &deck, "dc_sweep", cancel)?
        .into_iter()
        .next()
        .ok_or_else(|| "ngspice returned no sweep".to_string())?;

    let mut traces = Vec::new();
    for net in nets {
        let node = node_of(&deck, net)?;
        let t = plot
            .find_trace(&node)
            .or_else(|| plot.find_trace(&format!("v({node})")))
            .ok_or_else(|| format!("no result for net `{net}`"))?;
        traces.push(SweepTrace {
            name: format!("V({net})"),
            unit: Unit::Volt,
            values: t.values.magnitude(),
        });
    }
    for part in parts {
        let t = deck
            .ammeter_branches
            .get(part)
            .and_then(|b| plot.find_trace(b))
            .ok_or_else(|| format!("no current available for `{part}`"))?;
        traces.push(SweepTrace {
            name: format!("I({part})"),
            unit: Unit::Ampere,
            values: t.values.magnitude(),
        });
    }
    Ok(DcSweepResult {
        x: plot.x,
        x_name,
        x_unit,
        traces,
    })
}

// ---------------------------------------------------------------------------------------------
// Loop gain
// ---------------------------------------------------------------------------------------------

/// Pin where a feedback loop can be opened: the input of something with gain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LoopBreakPoint {
    pub component: ComponentId,
    pub reference: String,
    pub pin: String,
    pub pin_name: String,
    pub net: String,
    /// It is the feedback of a step-down converter, which is averaged over a period. True if the
    /// gains of its chip are known.
    pub converter: Option<bool>,
}

/// Which of the two test signals the deck contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopInjection {
    Voltage,
    Current,
}

/// Test signal inserted between one pin and its net.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopProbe {
    pub component: ComponentId,
    pub pin: String,
    pub injection: LoopInjection,
}

/// Node name on the pin's side of the probe.
pub(crate) const LOOP_PIN_NODE: &str = "int_loop_pin";

/// Inputs in a sensible order: inverting amplifier inputs first, since that is where feedback
/// normally arrives.
#[must_use]
pub fn loop_break_points(doc: &SchematicDocument) -> Vec<LoopBreakPoint> {
    let mut found: Vec<(u8, LoopBreakPoint)> = Vec::new();
    for comp in &doc.components {
        let class = ComponentClass::classify(comp);
        for pid in &comp.pins {
            let Some(pin) = doc.pins.get(pid.0 as usize) else {
                continue;
            };
            let name = pin.name.trim().to_ascii_uppercase();
            let rank = match (class, name.as_str()) {
                (ComponentClass::OpAmp, "-" | "IN-" | "INN" | "INV") => 0,
                (ComponentClass::OpAmp, "+" | "IN+" | "INP" | "NONINV") => 1,
                (ComponentClass::Subcircuit, "FB" | "REF" | "ADJ") => 2,
                (ComponentClass::Regulator, _)
                    if name == "REF" || FEEDBACK.contains(&pin_name(pin).as_str()) =>
                {
                    2
                }
                (ComponentClass::Bjt, "B" | "BASE") | (ComponentClass::Mosfet, "G" | "GATE") => 3,
                _ => continue,
            };
            let net = pin
                .net
                .and_then(|n| doc.nets.get(n.0 as usize))
                .filter(|n| !n.is_ground && n.pins.len() > 1);
            if let Some(net) = net {
                found.push((
                    rank,
                    LoopBreakPoint {
                        component: comp.id,
                        reference: comp.reference.clone(),
                        pin: pin.number.clone(),
                        pin_name: pin.name.clone(),
                        net: net.name.clone(),
                        converter: (rank == 2 && class == ComponentClass::Regulator)
                            .then(|| feedback_design(doc, comp, &HashMap::new()))
                            .flatten()
                            .filter(|d| d.shape == RegulatorShape::StepDown)
                            .map(|_| is_published(comp)),
                    },
                ));
            }
        }
    }
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, p)| p).collect()
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LoopGainResult {
    pub freqs_hz: Vec<f64>,
    pub mag_db: Vec<f64>,
    /// Continuous, 0° for plain negative feedback at low frequency.
    pub phase_deg: Vec<f64>,
    pub stability: BodeStability,
    /// Of a switching converter: what it was solved with, and how far the answer may be off.
    pub converter: Option<ConverterLoop>,
}

/// What isn't known of a converter, and what follows from it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConverterLoop {
    #[serde(flatten)]
    pub model: Converter,
    /// Least and most over the usual ramps and what may be left of the output capacitors. None if
    /// the loop gain doesn't fall below 1 in one of the cases.
    pub crossover_hz: Option<[f64; 2]>,
    pub margin_deg: Option<[f64; 2]>,
}

/// Feedback pins of the step-down converters of a circuit.
#[must_use]
pub fn converter_loops(doc: &SchematicDocument) -> Vec<LoopBreakPoint> {
    let mut found = loop_break_points(doc);
    found.retain(|p| p.converter.is_some());
    found
}

/// Loop gain T of the feedback loop through one pin, without disturbing the operating point.
///
/// Uses Middlebrook's double injection. Voltage injection alone is only right when the pin draws no
/// current and current injection alone only when its driver is ideal; combining them,
/// `T = (Tv·Ti - 1) / (Tv + Ti + 2)`, is exact for any impedances.
#[allow(clippy::too_many_arguments)]
pub fn run_loop_gain(
    worker: &mut WarmWorkerClient,
    doc: &SchematicDocument,
    opts: &DeckOptions,
    component: ComponentId,
    pin: &str,
    given: &ConverterGiven,
    range: (f64, f64),
    cancel: Option<&AtomicBool>,
) -> Result<LoopGainResult, String> {
    let point = loop_break_points(doc)
        .into_iter()
        .find(|p| p.component == component && p.pin == pin)
        .ok_or_else(|| "the loop can't be opened at that pin".to_string())?;
    let chip = doc
        .components
        .iter()
        .find(|c| c.id == component && point.converter.is_some());
    let Some(chip) = chip else {
        return loop_at(worker, doc, opts, &point, range, cancel);
    };
    let edits = &opts.value_overrides;
    let design = feedback_design(doc, chip, edits)
        .ok_or_else(|| format!("The feedback of {} can't be read", point.reference))?;
    let model = Converter::read(doc, chip, &design, edits, &given.checked()?)?;
    // Averaging says nothing about half the clock and above.
    let stop = range.1.min(model.clock_hz / 2.0);
    let range = (range.0.min(stop / 10.0), stop);
    let mut at = |corner| {
        let mut opts = opts.clone();
        opts.converter = Some((model.clone(), corner));
        loop_at(worker, doc, &opts, &point, range, cancel)
    };
    let mut middle = at(Corner::MIDDLE)?;
    let mut all = vec![middle.stability];
    for corner in Corner::extremes(model.control) {
        all.push(at(corner)?.stability);
    }
    let span = |of: fn(&BodeStability) -> Option<f64>| {
        let values: Option<Vec<f64>> = all.iter().map(of).collect();
        values.map(|v| {
            [
                v.iter().copied().fold(f64::INFINITY, f64::min),
                v.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            ]
        })
    };
    middle.converter = Some(ConverterLoop {
        crossover_hz: span(|s| s.gain_crossover_hz),
        margin_deg: span(|s| s.phase_margin_deg),
        model,
    });
    Ok(middle)
}

#[allow(clippy::many_single_char_names)]
fn loop_at(
    worker: &mut WarmWorkerClient,
    doc: &SchematicDocument,
    opts: &DeckOptions,
    point: &LoopBreakPoint,
    (f_start_hz, f_stop_hz): (f64, f64),
    cancel: Option<&AtomicBool>,
) -> Result<LoopGainResult, String> {
    let (component, pin) = (point.component, &point.pin);
    let analysis = AnalysisConfig::AcSmallSignal {
        sweep: AcSweepKind::Decade,
        points: POINTS_PER_DECADE,
        f_start_hz,
        f_stop_hz,
    };
    let mut measure = |injection| -> Result<(PlotData, String), String> {
        let mut opts = opts.clone();
        opts.inject_ammeters = false;
        opts.loop_probe = Some(LoopProbe {
            component,
            pin: pin.clone(),
            injection,
        });
        let deck = build_spice_deck(doc, &analysis, &opts).map_err(|e| e.to_string())?;
        let node = node_of(&deck, &point.net)?;
        // Something besides the test signal has to be at the pin.
        let text = deck.spice_deck.to_ascii_lowercase();
        let is_connected = match point.converter {
            Some(_) => text.contains("\nb_cvv_"),
            None => text.lines().any(|l| {
                !l.contains("_loop_probe ") && l.split_whitespace().any(|w| w == LOOP_PIN_NODE)
            }),
        };
        if !is_connected {
            let who = &point.reference;
            return Err(match point.converter {
                Some(_) => format!("Nothing feeds the input of {who}. Connect a supply to it"),
                None => format!("{who} is not simulated, so it has no loop gain"),
            });
        }
        let plot = solve(worker, &deck, "loop_gain", cancel)?
            .into_iter()
            .next()
            .ok_or_else(|| "ngspice returned no AC result".to_string())?;
        Ok((plot, node))
    };
    let complex = |plot: &PlotData, name: &str| match plot
        .find_trace(name)
        .or_else(|| plot.find_trace(&format!("v({name})")))
        .map(|t| &t.values)
    {
        Some(TraceValues::Complex(v)) => Ok(v.clone()),
        _ => Err(format!("no AC result for `{name}`")),
    };

    let (volt, node) = measure(LoopInjection::Voltage)?;
    let returned = complex(&volt, &node)?;
    let forward = complex(&volt, LOOP_PIN_NODE)?;
    let (curr, _) = measure(LoopInjection::Current)?;
    let through = complex(&curr, "v_loop_probe#branch")?;

    let loop_gain: Vec<(f64, f64)> = returned
        .iter()
        .zip(&forward)
        .zip(&through)
        .map(|((&y, &x), &i)| {
            let tv = neg(div(y, x));
            // 1 A enters at the pin: `1 + i` goes into the pin, `-i` back into the driver, so
            // `Ti = -i / (1 + i)`. Multiplied by `1 + i`, for a pin that draws nothing.
            let pin = (1.0 + i.0, i.1);
            let num = mul(tv, neg(i));
            let den = mul((tv.0 + 2.0, tv.1), pin);
            div((num.0 - pin.0, num.1 - pin.1), (den.0 - i.0, den.1 - i.1))
        })
        .collect();
    let values = TraceValues::Complex(loop_gain);
    let mag_db = values.magnitude_db();
    let mut phase_deg = values.phase_deg_unwrapped();
    // Unwrapping starts anywhere in ±180°; keep the start at or below +90° so margins read normally.
    if phase_deg.first().is_some_and(|p| *p > 135.0) {
        for p in &mut phase_deg {
            *p -= 360.0;
        }
    }
    let stability = analyze_bode_stability(&volt.x, &mag_db, &phase_deg);
    Ok(LoopGainResult {
        freqs_hz: volt.x,
        mag_db,
        phase_deg,
        stability,
        converter: None,
    })
}

type C = (f64, f64);
fn neg(a: C) -> C {
    (-a.0, -a.1)
}
fn mul(a: C, b: C) -> C {
    (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
}
fn div(a: C, b: C) -> C {
    let d = b.0.mul_add(b.0, b.1 * b.1).max(f64::MIN_POSITIVE);
    ((a.0 * b.0 + a.1 * b.1) / d, (a.1 * b.0 - a.0 * b.1) / d)
}
