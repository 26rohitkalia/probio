//! What each tool does.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use probio_app_core::share::is_internal_trace_name;
use probio_core::calculators::{
    calc_buck_converter, calc_opamp_gain, calc_pcb_trace, calc_rc_filter, calc_voltage_divider,
};
use probio_core::dsp::measure_waveform;
use probio_core::signal::{PlotData, TraceValues};
use probio_core::value::{parse_engineering_value, ESeries};
use probio_core::ComponentId;
use probio_kicad::{
    audit_component_parameters, load_hierarchical_schematic, plan_project_patches, ComponentClass,
    ParameterIssue, ParameterSeverity, ProbioConfig, SchematicComponent, SchematicDocument,
    SymbolPatch,
};
use probio_sim::converters::ConverterGiven;
use probio_sim::copper::crosstalk::CrosstalkQuestion;
use probio_sim::copper::emission::EmissionQuestion;
use probio_sim::copper::impedance::ImpedanceQuestion;
use probio_sim::copper::memory::MemoryQuestion;
use probio_sim::copper::pairs::PairQuestion;
use probio_sim::copper::supply::{UP_TO_HZ, USUAL_SHARE, USUAL_STEP_A};
use probio_sim::copper::switching::Given;
use probio_sim::copper::waveform::WaveQuestion;
use probio_sim::copper::wiring::WiringReport;
use probio_sim::magnetics::Question;
use probio_sim::yield_bench::YieldQuestion;
use probio_sim::{
    build_spice_deck, check_board, check_spec, discover_environment, explain_net, name_traces,
    required_analysis, stress_reports, suggest_tran_step, AcSweepKind, AnalysisConfig, CheckInput,
    DeckOptions, FaultMode, SanitizePolicy, VirtualBenchElement, WarmWorkerClient,
};
use serde_json::{json, Map, Value};

use super::resolve_scoped_path;
use crate::resolve_sch_path;

/// Signals to give when nobody says which.
const MOST_SIGNALS: usize = 60;
/// Pins of one net to list, and other long lists.
const MOST_ROWS: usize = 40;

/// The schematic that is meant. Without a `project`, the only one there is.
fn project(workspace_root: &Path, args: &Value) -> Result<PathBuf, String> {
    let root = resolve_scoped_path(workspace_root, ".")?;
    let mut known = Vec::new();
    projects_in(&root, 4, &mut known);
    known.sort();
    let list: Vec<String> = known
        .iter()
        .take(MOST_ROWS)
        .map(|p| p.strip_prefix(&root).unwrap_or(p).display().to_string())
        .collect();
    let list = list.join(", ");
    if let Some(asked) = args.get("project").and_then(Value::as_str) {
        return resolve_scoped_path(&root, asked)
            .and_then(|path| resolve_sch_path(&path))
            .map_err(|e| {
                if known.is_empty() || e.starts_with("access denied") {
                    e
                } else {
                    format!("{e}. Projects in the workspace: {list}")
                }
            });
    }
    // One in the workspace itself goes before others in its folders.
    let mut top = known.iter().filter(|p| p.parent() == Some(&root));
    match (&known[..], top.next(), top.next()) {
        ([], ..) => resolve_sch_path(&root)
            .map_err(|_| "there is no KiCad project in the workspace: give `project`".into()),
        ([one], ..) | (_, Some(one), None) => resolve_sch_path(one),
        _ => Err(format!("give `project`, one of: {list}")),
    }
}

fn projects_in(folder: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten().take(2000) {
        let path = entry.path();
        let hidden = entry.file_name().to_string_lossy().starts_with('.');
        // A link may lead out of the workspace or in a circle.
        let Some(kind) = entry
            .file_type()
            .ok()
            .filter(|k| !k.is_symlink() && !hidden)
        else {
            continue;
        };
        if kind.is_dir() && depth > 0 {
            projects_in(&path, depth - 1, found);
        } else if path.extension().is_some_and(|e| e == "kicad_pro") {
            found.push(path);
        }
    }
}

/// The part that is meant by a reference.
fn part<'a>(doc: &'a SchematicDocument, name: &str) -> Result<&'a SchematicComponent, String> {
    let is = |own: &str| own.eq_ignore_ascii_case(name);
    let parts = &doc.components;
    parts
        .iter()
        .find(|c| is(&c.reference))
        .or_else(|| parts.iter().find(|c| is(&c.part)))
        .ok_or_else(|| format!("there is no part `{name}` on the schematic"))
}

/// The parts and nets of a circuit, or only those around one part or net.
fn circuit(
    doc: &SchematicDocument,
    args: &Value,
) -> Result<(Vec<Value>, Map<String, Value>), String> {
    let word = |key: &str| args.get(key).and_then(Value::as_str);
    let one = word("part").map(|name| part(doc, name)).transpose()?;
    let on = word("net")
        .map(|name| {
            let found = doc.nets.iter().find(|n| n.name.eq_ignore_ascii_case(name));
            found.ok_or_else(|| format!("there is no net `{name}` on the schematic"))
        })
        .transpose()?;
    let owner = |pin: &probio_core::PinId| {
        let pin = doc.pins.get(pin.0 as usize)?;
        Some((pin, doc.components.get(pin.component.0 as usize)?))
    };
    let wanted = word("matching").map(str::to_lowercase);
    let fits = |names: &[&str]| {
        let has = |w: &String| names.iter().any(|n| n.to_lowercase().contains(w));
        wanted.as_ref().map_or(true, has)
    };
    let real = |c: &SchematicComponent| {
        !c.is_power_symbol()
            && !c.is_pwr_flag()
            && ComponentClass::classify(c) != ComponentClass::DnpMechanical
    };
    let touches = |c: &SchematicComponent| {
        let near = |net: &probio_kicad::ElectricalNet| {
            let mut pins = net.pins.iter().filter_map(owner);
            pins.any(|(_, other)| other.part == c.part)
        };
        one.map_or(true, |o| o.part == c.part) && on.map_or(true, near)
    };
    let parts = doc
        .components
        .iter()
        .filter(|c| real(c) && touches(c) && fits(&[&c.reference, &c.value]))
        .map(|c| {
            json!({
                "reference": c.reference,
                "value": c.value,
                "class": format!("{:?}", ComponentClass::classify(c)),
                // Long names, that only matter once a part is looked at.
                "symbol": (one.is_some() || on.is_some()).then_some(&c.lib_id),
            })
        })
        .collect();
    let mut nets = Map::new();
    for net in &doc.nets {
        if on.is_some_and(|o| o.id != net.id) || !fits(&[&net.name]) {
            continue;
        }
        let mut pins: Vec<String> = Vec::new();
        let mut here = one.is_none();
        for (pin, c) in net.pins.iter().filter_map(owner).filter(|(_, c)| real(c)) {
            here |= one.is_some_and(|o| o.part == c.part);
            let named = !pin.name.is_empty() && pin.name != "~" && pin.name != pin.number;
            pins.push(if named {
                format!("{}.{} {}", c.part, pin.number, pin.name)
            } else {
                format!("{}.{}", c.part, pin.number)
            });
        }
        if here && !pins.is_empty() {
            let more = pins.len().saturating_sub(MOST_ROWS);
            if more > 1 && on.is_none() {
                pins.truncate(MOST_ROWS);
                pins.push(format!("and {more} more"));
            }
            nets.insert(net.name.clone(), json!(pins));
        }
    }
    Ok((parts, nets))
}

/// Parts that lack the same are one row.
fn lacking(issues: &[ParameterIssue]) -> Vec<Value> {
    let mut rows: Vec<(ParameterSeverity, String, Vec<&str>, &ParameterIssue)> = Vec::new();
    for i in issues {
        let text = i.message.replacen(&i.reference, "", 1);
        let text = text.trim_start_matches([':', ' ']).to_string();
        let same = rows.iter_mut().find(|(s, t, _, first)| {
            *s == i.severity && *t == text && first.suggested_fix == i.suggested_fix
        });
        match same {
            Some(row) => row.2.push(&i.reference),
            None => rows.push((i.severity, text, vec![&i.reference], i)),
        }
    }
    rows.sort_by_key(|(s, ..)| match s {
        ParameterSeverity::RequiredBeforeRun => 0,
        ParameterSeverity::RequiredForMcSoa => 1,
        ParameterSeverity::OptionalParasitic => 2,
    });
    rows.iter()
        .map(|(severity, text, parts, first)| {
            json!({
                "needed_for": match severity {
                    ParameterSeverity::RequiredBeforeRun => "simulation",
                    ParameterSeverity::RequiredForMcSoa => "tolerance and stress analyses",
                    ParameterSeverity::OptionalParasitic => "more detail",
                },
                "parts": parts, "says": text, "field": first.field,
                "suggested": first.suggested_fix,
            })
        })
        .collect()
}

/// What is asked of a simulation: every net, or some signals and how they move.
struct Signals {
    rows: Map<String, Value>,
    left_out: usize,
    waves: Option<Value>,
}

/// The range of each net and of the current through each part. `through` names the branch that
/// measures a part.
fn signals(
    plot: &PlotData,
    through: &std::collections::HashMap<String, String>,
    asked: Option<&[&str]>,
    points: Option<usize>,
) -> Result<Signals, String> {
    let mut all: Vec<(String, Vec<f64>)> = Vec::new();
    for tr in &plot.traces {
        let low = tr.name.to_ascii_lowercase();
        let name = if let Some((part, _)) = through.iter().find(|(_, b)| **b == low) {
            format!("I({part})")
        } else if is_internal_trace_name(&tr.name)
            || low.contains('#')
            || low.contains('.') && !tr.name.contains('/')
        {
            continue;
        } else {
            tr.name.clone()
        };
        let values = match &tr.values {
            TraceValues::Real(v) => v.clone(),
            TraceValues::Complex(_) => tr.values.magnitude(),
        };
        all.push((name, values));
    }
    let picked: Vec<&(String, Vec<f64>)> = if let Some(names) = asked {
        names
            .iter()
            .map(|n| {
                all.iter().find(|(own, _)| own.eq_ignore_ascii_case(n)).ok_or_else(|| {
                    format!("nothing called `{n}` was simulated. Nets are named as inspect_schematic does, currents as I(R1)")
                })
            })
            .collect::<Result<_, String>>()?
    } else {
        // Voltages say most, and those that KiCad numbered least.
        let mut order: Vec<_> = all.iter().filter(|(n, _)| !n.starts_with("I(")).collect();
        order.sort_by_key(|(n, _)| n.starts_with("Net-(") || n.starts_with("unconnected"));
        order
    };
    let most = if asked.is_some() {
        usize::MAX
    } else {
        MOST_SIGNALS
    };
    let mut rows = Map::new();
    for (name, values) in picked.iter().take(most) {
        let row = if let [value] = values[..] {
            json!({ "value": value })
        } else {
            let Ok(m) = measure_waveform(&plot.x, values) else {
                continue;
            };
            json!({ "min": m.min, "max": m.max, "rms": m.rms })
        };
        rows.insert(name.clone(), row);
    }
    let waves = points
        .filter(|_| asked.is_some() && plot.x.len() > 1)
        .map(|n| {
            let last = plot.x.len() - 1;
            let n = n.clamp(2, 500).min(last + 1);
            // Even steps along the horizontal axis, as the simulator's own are not.
            let log = plot.x[0] > 0.0 && plot.x_name.to_ascii_lowercase().starts_with("freq");
            let (from, to) = (plot.x[0], plot.x[last]);
            #[allow(clippy::cast_precision_loss)]
            let at: Vec<usize> = (0..n)
                .map(|i| {
                    let share = i as f64 / (n - 1) as f64;
                    let x = if log {
                        from * (to / from).powf(share)
                    } else {
                        from + share * (to - from)
                    };
                    plot.x.partition_point(|v| *v < x).min(last)
                })
                .collect();
            let of = |v: &[f64]| {
                at.iter()
                    .filter_map(|&i| v.get(i).copied())
                    .collect::<Vec<_>>()
            };
            let series: Map<String, Value> = picked
                .iter()
                .map(|(name, v)| (name.clone(), json!(of(v))))
                .collect();
            json!({ "x": of(&plot.x), "x_is": plot.x_name, "y": series })
        });
    Ok(Signals {
        left_out: picked.len().saturating_sub(most),
        rows,
        waves,
    })
}

/// The worst place of each net.
fn worst_places(report: &WiringReport) -> Vec<Value> {
    let mut rows: Vec<(f64, Value)> = report
        .nets
        .iter()
        .filter_map(|n| {
            let worst = n
                .places
                .iter()
                .max_by(|a, b| a.milliohms.total_cmp(&b.milliohms))?;
            Some((
                worst.milliohms,
                json!({
                    "net": n.net, "from": n.from, "to": worst.part, "milliohms": worst.milliohms,
                    "nanohenries": worst.nanohenries, "picofarads": n.picofarads,
                }),
            ))
        })
        .collect();
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    rows.into_iter().map(|(_, row)| row).collect()
}

pub(super) fn call(workspace_root: &Path, name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "review_design" => {
            let sch = project(workspace_root, args)?;
            let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
            let stop = args.get("stop").and_then(Value::as_str).unwrap_or("2m");
            crate::board::design_review(&sch, &doc, stop)
        }
        "inspect_schematic" => {
            let sch = project(workspace_root, args)?;
            let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
            let issues = audit_component_parameters(&doc.components);
            let blocking = issues
                .iter()
                .filter(|i| i.severity == ParameterSeverity::RequiredBeforeRun)
                .count();
            let (parts, nets) = circuit(&doc, args)?;
            let ground: Vec<&str> = doc
                .nets
                .iter()
                .filter(|n| n.is_ground)
                .map(|n| n.name.as_str())
                .collect();
            Ok(json!({
                "schematic": sch.display().to_string(),
                "has_board": sch.with_extension("kicad_pcb").is_file(),
                "component_count": parts.len(),
                "net_count": nets.len(),
                "blocking_issues": blocking,
                "ready": blocking == 0,
                "components": parts,
                "nets": nets,
                "ground": ground,
                "assumptions": crate::assumptions(&sch)?,
            }))
        }
        "audit_parameters" => {
            let sch = project(workspace_root, args)?;
            let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
            let issues = audit_component_parameters(&doc.components);
            let blocking = issues
                .iter()
                .filter(|i| i.severity == ParameterSeverity::RequiredBeforeRun)
                .count();
            Ok(json!({
                "schematic": sch.display().to_string(),
                "blocking_count": blocking,
                "total_issues": issues.len(),
                "issues": lacking(&issues),
            }))
        }
        "run_simulation" => {
            let sch = project(workspace_root, args)?;
            if args.get("analysis").and_then(Value::as_str) == Some("loop") {
                let given = ConverterGiven {
                    load_amps: args.get("load_amps").and_then(Value::as_f64),
                    ..ConverterGiven::default()
                };
                let part = args.get("part").and_then(Value::as_str);
                return Ok(json!({ "loops": crate::loops::loops(&sch, part, &given)? }));
            }
            let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
            let analysis_kind = args
                .get("analysis")
                .and_then(Value::as_str)
                .unwrap_or("tran");
            let analysis = match analysis_kind {
                "op" => AnalysisConfig::OperatingPoint,
                "ac" => {
                    let f0 = parse_engineering_value(
                        args.get("f_start").and_then(Value::as_str).unwrap_or("10"),
                    )
                    .map_err(|e| e.to_string())?
                    .value;
                    let f1 = parse_engineering_value(
                        args.get("f_stop").and_then(Value::as_str).unwrap_or("1Meg"),
                    )
                    .map_err(|e| e.to_string())?
                    .value;
                    AnalysisConfig::AcSmallSignal {
                        sweep: AcSweepKind::Decade,
                        points: 35,
                        f_start_hz: f0.max(1e-3),
                        f_stop_hz: f1.max(1.0),
                    }
                }
                _ => {
                    let stop = parse_engineering_value(
                        args.get("stop").and_then(Value::as_str).unwrap_or("2m"),
                    )
                    .map_err(|e| e.to_string())?
                    .value;
                    AnalysisConfig::Transient {
                        step_s: suggest_tran_step(stop, None),
                        stop_s: stop,
                        start_s: 0.0,
                        max_step_s: None,
                        uic: args.get("uic").and_then(Value::as_bool).unwrap_or(false),
                    }
                }
            };

            let project_dir = sch.parent().map(Path::to_path_buf);
            let allowed_roots = project_dir.iter().cloned().collect::<Vec<_>>();
            let (loads, copper) = crate::board_facts(&sch)?;
            let wiring = args
                .get("board")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                .then(|| crate::board::wiring(&sch, &doc, copper.as_ref()))
                .transpose()?;
            let mut opts = DeckOptions {
                wiring: wiring.map(Arc::new),
                virtual_bench: loads
                    .iter()
                    .cloned()
                    .map(VirtualBenchElement::ChipLoad)
                    .collect(),
                inject_ammeters: true,
                sanitize_policy: SanitizePolicy {
                    allowed_roots: allowed_roots.clone(),
                    project_dir: project_dir.clone(),
                    allow_osdi: false,
                },
                ..DeckOptions::default()
            };

            for (name, value) in args["overrides"].as_object().into_iter().flatten() {
                let value = value.as_str().unwrap_or_default().to_string();
                opts.value_overrides.insert(part(&doc, name)?.id, value);
            }
            for (name, mode) in args["bypasses"].as_object().into_iter().flatten() {
                opts.virtual_bench.push(VirtualBenchElement::Fault {
                    component: ComponentId(part(&doc, name)?.id.0),
                    mode: if mode == "OPEN" {
                        FaultMode::Open
                    } else {
                        FaultMode::Short
                    },
                });
            }

            let gen = build_spice_deck(&doc, &analysis, &opts).map_err(|e| e.to_string())?;
            let env = discover_environment();
            let worker_bin = env
                .worker_bin_path
                .ok_or_else(|| "probio-sim-worker binary not found".to_string())?;
            let mut client = WarmWorkerClient::spawn(worker_bin, env.libngspice_path)
                .map_err(|e| e.to_string())?;
            client.set_include_policy(project_dir, allowed_roots);
            let (db, _log, elapsed_ms, ran) = client
                .run_deck_with_chips(&gen.spice_deck, &gen.chips, "mcp_run")
                .map_err(|e| e.to_string())?;
            let mut plot = db
                .plots
                .into_iter()
                .next()
                .ok_or_else(|| "simulation returned empty plot".to_string())?;
            name_traces(&doc, &mut plot);

            let asked: Option<Vec<&str>> = args["nets"]
                .as_array()
                .map(|all| all.iter().filter_map(Value::as_str).collect());
            if let Some(ground) = asked.iter().flatten().find(|name| {
                let mut grounds = doc.nets.iter().filter(|n| n.is_ground);
                grounds.any(|n| n.name.eq_ignore_ascii_case(name))
            }) {
                return Err(format!(
                    "`{ground}` is ground: every voltage is measured against it"
                ));
            }
            let points = args["points"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok());
            let found = signals(&plot, &gen.ammeter_branches, asked.as_deref(), points)?;
            let soa_rows = stress_reports(&doc, &plot, &gen.ammeter_branches);
            let input = CheckInput {
                doc: &doc,
                edits: &opts.value_overrides,
                plot: Some(&plot),
                ammeter_branches: &gen.ammeter_branches,
                model_notes: &gen.model_notes,
                rails: &gen.rails,
                stress: &soa_rows,
                mcu_specs: &gen.chips.mcus,
                chips: &ran,
                loads: &loads,
                copper: copper.as_ref(),
            };
            let checks = check_board(&input);
            let chips: Vec<Value> = ran
                .mcus
                .iter()
                .map(|m| {
                    json!({
                        "reference": m.reference,
                        "runs_as": m.variant,
                        "clock_hz": m.f_cpu_hz,
                        "serial_output": m.uart_tx,
                        "pins": m.pin_states,
                        "in_function": m.pc_symbol,
                        "crash": m.fault,
                        "not_simulated": m.not_simulated,
                        "setup_mistakes": m.mistakes,
                    })
                })
                .collect();
            let why: serde_json::Map<String, Value> = args
                .get("why")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|net| {
                    let answer = match explain_net(&input, net) {
                        Ok(why) => json!(why),
                        Err(e) => json!({ "error": e }),
                    };
                    (net.to_string(), answer)
                })
                .collect();
            let mut stressed: Vec<_> = soa_rows
                .iter()
                .filter(|s| s.max_stress_pct >= 50.0)
                .collect();
            stressed.sort_by(|a, b| b.max_stress_pct.total_cmp(&a.max_stress_pct));
            stressed.truncate(MOST_ROWS);
            let not_real: Vec<Value> = gen
                .model_notes
                .iter()
                .map(|n| {
                    json!({ "reference": n.reference, "left_out": n.left_out, "reason": n.reason })
                })
                .collect();
            Ok(json!({
                "verdict": checks.verdict,
                "findings": checks.findings,
                "checks_made": checks.coverage,
                "parts_not_simulated_as_themselves": not_real,
                "signals": found.rows,
                "signals_left_out": (found.left_out > 0).then_some(found.left_out),
                "waveforms": found.waves,
                "stressed_parts": stressed,
                "chip_supplies": checks.supplies,
                "power": checks.power,
                "why": why,
                "chips": chips,
                "devices": ran.devices,
                "analysis": plot.plot_name,
                "point_count": plot.x.len(),
                "elapsed_ms": elapsed_ms,
            }))
        }
        "analyze_copper" => {
            let sch = project(workspace_root, args)?;
            let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
            let (_, copper) = crate::board_facts(&sch)?;
            let wiring = crate::board::wiring(&sch, &doc, copper.as_ref())?;
            let net = args.get("net").and_then(Value::as_str);
            let report = crate::board::report(&wiring, net)?;
            let nets = if net.is_some() {
                json!(report.nets)
            } else {
                json!(worst_places(&report))
            };
            Ok(json!({
                "nets": nets, "not_routed": report.not_routed, "capacitors": report.capacitors,
                "stackup_from_board": report.stackup_from_board, "grid_mm": report.grid_mm,
            }))
        }
        "analyze_switching" => {
            let sch = project(workspace_root, args)?;
            let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
            let (_, copper) = crate::board_facts(&sch)?;
            let number = |key: &str| args.get(key).and_then(Value::as_f64);
            let given = Given {
                rail_volts: number("volts"),
                edge_ns: number("edge_ns"),
                node_pf: number("node_pf"),
            }
            .checked()?;
            let stage = args.get("stage").and_then(Value::as_str);
            let fixes = args.get("fixes").and_then(Value::as_bool).unwrap_or(true);
            let loops = crate::board::switching(&doc, copper.as_ref(), stage, &given, fixes)?;
            Ok(json!({ "stages": loops }))
        }
        "analyze_supply" => {
            let sch = project(workspace_root, args)?;
            let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
            let (_, copper) = crate::board_facts(&sch)?;
            let number = |key: &str| args.get(key).and_then(Value::as_f64);
            let ask = crate::board::SupplyAsk {
                part: args.get("part").and_then(Value::as_str),
                net: args.get("net").and_then(Value::as_str),
                volts: number("volts"),
                share: number("ripple_percent").unwrap_or(100.0 * USUAL_SHARE) / 100.0,
                amps: number("step_ma").unwrap_or(1e3 * USUAL_STEP_A) / 1e3,
                up_to_hz: number("up_to_mhz").map_or(UP_TO_HZ, |m| m * 1e6),
                fixes: args.get("fixes").and_then(Value::as_bool).unwrap_or(true),
                most: 3,
            };
            crate::board::supply(&doc, copper.as_ref(), &ask)
        }
        "analyze_heat" => {
            let sch = project(workspace_root, args)?;
            let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
            let number = |key: &str| args.get(key).and_then(Value::as_f64);
            let given = args.get("watts").and_then(Value::as_object);
            let watts = given
                .into_iter()
                .flatten()
                .map(|(part, w)| Some((part.clone(), w.as_f64()?)))
                .collect::<Option<_>>()
                .ok_or("the watts of a part must be a number")?;
            let around = [number("air_c"), number("limit_c")];
            let stop = args.get("stop").and_then(Value::as_str).unwrap_or("2m");
            let fixes = args.get("fixes").and_then(Value::as_bool).unwrap_or(true);
            let pulse = probio_sim::copper::cooling::Pulse {
                on_s: number("pulse_s"),
                period_s: number("period_s"),
            };
            crate::board::heat(&sch, &doc, around, watts, stop, fixes, pulse)
        }
        "analyze_crosstalk" => {
            let text = |key: &str| args.get(key).and_then(Value::as_str);
            let sch = project(workspace_root, args)?;
            let number = |key: &str| args.get(key).and_then(Value::as_f64);
            let question = CrosstalkQuestion {
                net: text("net").map(String::from),
                edge_s: number("rise_s"),
                swing_v: number("swing_v"),
                limit_v: number("limit_v"),
                ..CrosstalkQuestion::default()
            };
            let report = crate::board::crosstalk(&sch, &question)?;
            let mut found = serde_json::to_value(report).map_err(|e| e.to_string())?;
            for drawing in ["map", "wave"] {
                found[drawing].take();
            }
            Ok(found)
        }
        "analyze_pairs" => {
            let text = |key: &str| args.get(key).and_then(Value::as_str);
            let sch = project(workspace_root, args)?;
            let question = PairQuestion {
                net: text("net").map(String::from),
                kind: text("kind").map(crate::board::pair_kind).transpose()?,
                in_3d: args.get("in_3d").and_then(Value::as_bool) == Some(true),
                ..PairQuestion::default()
            };
            let report = crate::board::pairs(&sch, &question)?;
            let mut found = serde_json::to_value(report).map_err(|e| e.to_string())?;
            found["traces"].take();
            Ok(found)
        }
        "analyze_impedance" => {
            let text = |key: &str| args.get(key).and_then(Value::as_str);
            let sch = project(workspace_root, args)?;
            let question = ImpedanceQuestion {
                net: text("net").map(String::from),
                target_ohm: args.get("target_ohm").and_then(Value::as_f64),
                edge_s: args.get("rise_s").and_then(Value::as_f64),
                ..ImpedanceQuestion::default()
            };
            let (report, nets) = crate::board::impedance(&sch, &question)?;
            let mut found = serde_json::to_value(report).map_err(|e| e.to_string())?;
            found["map"].take();
            // Which tracks they are only helps the program that writes them.
            for fix in found["fixes"].as_array_mut().into_iter().flatten() {
                fix["sources"].take();
            }
            let mut names: Vec<String> = nets
                .iter()
                .map(|n| match &n.partner {
                    Some(other) => format!("{}, with {other}", n.net),
                    None => n.net.clone(),
                })
                .collect();
            let more = names.len().saturating_sub(MOST_ROWS);
            names.truncate(MOST_ROWS);
            found["nets"] = json!(names);
            found["more_nets"] = json!((more > 0).then_some(more));
            if args.get("waveform").and_then(Value::as_bool) == Some(true) {
                let question = WaveQuestion {
                    net: found["net"].as_str().map(String::from),
                    series_ohm: args.get("series_ohm").and_then(Value::as_f64),
                    in_3d: args.get("in_3d").and_then(Value::as_bool) == Some(true),
                    ..WaveQuestion::default()
                };
                let report = crate::board::waveform(&sch, &question)?;
                let mut wave = serde_json::to_value(report).map_err(|e| e.to_string())?;
                wave["traces"].take();
                found["waveform"] = wave;
            }
            if args.get("memory").and_then(Value::as_bool) == Some(true) {
                let question = MemoryQuestion {
                    net: args.get("net").and_then(Value::as_str).map(String::from),
                    ..MemoryQuestion::default()
                };
                let report = crate::board::memory(&sch, &question)?;
                let mut memory = serde_json::to_value(report).map_err(|e| e.to_string())?;
                memory["eye"]["traces"].take();
                found["memory"] = memory;
            }
            Ok(found)
        }
        "analyze_emissions" => {
            let text = |key: &str| args.get(key).and_then(Value::as_str);
            let sch = project(workspace_root, args)?;
            let question: EmissionQuestion = serde_json::from_value(Value::Object(
                args.as_object()
                    .into_iter()
                    .flatten()
                    .filter(|(k, _)| {
                        ["standard", "signals", "cables", "tried"].contains(&k.as_str())
                    })
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            ))
            .map_err(|e| format!("the question can't be read: {e}"))?;
            let mut found =
                serde_json::to_value(crate::board::emissions(&sch, &question, text("stop"))?)
                    .map_err(|e| e.to_string())?;
            // Pictures and curves help nobody who reads them as text.
            if let Some(all) = found.as_object_mut() {
                for key in ["map", "curve"] {
                    all.remove(key);
                }
                for f in all
                    .get_mut("fixes")
                    .and_then(Value::as_array_mut)
                    .into_iter()
                    .flatten()
                {
                    f.as_object_mut().map(|f| f.remove("outline"));
                }
            }
            Ok(found)
        }
        "analyze_inductor" => {
            let sch = project(workspace_root, args)?;
            let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
            let number = |key: &str| args.get(key).and_then(Value::as_f64);
            let word = |key: &str| args.get(key).and_then(Value::as_str).map(str::to_string);
            let turns = match args.get("turns") {
                None | Some(Value::Null) => None,
                Some(n) => Some(
                    n.as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .ok_or("the turns must be a whole number")?,
                ),
            };
            let question = Question {
                part: word("part"),
                core: word("core"),
                material: word("material"),
                turns,
                saturates_a: number("saturates_a"),
                ohm: number("ohm"),
                air_c: number("air_c"),
                limit_c: number("limit_c"),
            };
            let stop = args.get("stop").and_then(Value::as_str).unwrap_or("2m");
            let mut found =
                serde_json::to_value(crate::board::inductor(&sch, &doc, &question, stop)?)
                    .map_err(|e| e.to_string())?;
            // A curve of thousands of points helps nobody who reads it as text.
            if let Some(all) = found.as_object_mut() {
                all.remove("flux");
            }
            Ok(found)
        }
        "analyze_yield" => {
            let text = |key: &str| args.get(key).and_then(Value::as_str);
            let sch = project(workspace_root, args)?;
            let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
            let number = |key: &str| args.get(key).and_then(Value::as_f64);
            let question = YieldQuestion {
                net: text("net").ok_or("missing required `net` argument")?.into(),
                measure: crate::board::measure(text("measure").unwrap_or("rms"))?,
                allow_pct: number("allow_pct"),
                low: number("low"),
                high: number("high"),
                runs: args
                    .get("runs")
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok()),
                seed: None,
                tolerances: match args.get("tolerances") {
                    None | Some(Value::Null) => std::collections::BTreeMap::new(),
                    Some(given) => serde_json::from_value(given.clone())
                        .map_err(|_| "the tolerances must be numbers by reference")?,
                },
            };
            let stop = text("stop").unwrap_or("2m");
            let mut found =
                serde_json::to_value(crate::board::yield_of(&sch, &doc, &question, stop)?)
                    .map_err(|e| e.to_string())?;
            // The curves and every single result help nobody who reads them as text.
            if let Some(all) = found.as_object_mut() {
                for key in ["waves", "waves_x", "samples"] {
                    all.remove(key);
                }
            }
            Ok(found)
        }
        "verify_specs" => {
            let sch = project(workspace_root, args)?;
            let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
            let spec_path = if let Some(sp) = args.get("spec").and_then(Value::as_str) {
                resolve_scoped_path(workspace_root, sp)?
            } else {
                sch.parent()
                    .unwrap_or_else(|| Path::new("."))
                    .join("probio.toml")
            };
            let cfg = ProbioConfig::load(&spec_path)
                .map_err(|e| format!("failed to load `{}`: {e}", spec_path.display()))?;
            if cfg.specs.is_empty() {
                return Err(format!("no [[specs]] defined in `{}`", spec_path.display()));
            }
            let stop =
                parse_engineering_value(args.get("stop").and_then(Value::as_str).unwrap_or("2m"))
                    .map_err(|e| e.to_string())?
                    .value;
            let default_analysis = args
                .get("analysis")
                .and_then(Value::as_str)
                .unwrap_or("tran");
            let config_for = |name: &str| match name {
                "op" => AnalysisConfig::OperatingPoint,
                "ac" => AnalysisConfig::AcSmallSignal {
                    sweep: AcSweepKind::Decade,
                    points: 35,
                    f_start_hz: 10.0,
                    f_stop_hz: 1e6,
                },
                _ => AnalysisConfig::Transient {
                    step_s: suggest_tran_step(stop, None),
                    stop_s: stop,
                    start_s: 0.0,
                    max_step_s: None,
                    uic: false,
                },
            };
            let project_dir = sch.parent().map(Path::to_path_buf);
            let allowed_roots = project_dir.iter().cloned().collect::<Vec<_>>();
            let opts = DeckOptions {
                inject_ammeters: true,
                sanitize_policy: SanitizePolicy {
                    allowed_roots: allowed_roots.clone(),
                    project_dir: project_dir.clone(),
                    allow_osdi: false,
                },
                ..DeckOptions::default()
            };
            let env = discover_environment();
            let worker_bin = env
                .worker_bin_path
                .ok_or_else(|| "probio-sim-worker binary not found".to_string())?;
            let mut client = WarmWorkerClient::spawn(worker_bin, env.libngspice_path)
                .map_err(|e| e.to_string())?;
            client.set_include_policy(project_dir, allowed_roots);

            // Each analysis that a spec needs is run once.
            let mut runs = Vec::new();
            let mut checked = Vec::with_capacity(cfg.specs.len());
            let mut elapsed_ms = 0.0;
            for spec in &cfg.specs {
                let name = required_analysis(spec)?.unwrap_or(default_analysis);
                if !runs.iter().any(|(n, _, _)| *n == name) {
                    let gen = build_spice_deck(&doc, &config_for(name), &opts)
                        .map_err(|e| e.to_string())?;
                    let (db, _log, ms, _) = client
                        .run_deck_with_chips(&gen.spice_deck, &gen.chips, "mcp_verify")
                        .map_err(|e| e.to_string())?;
                    elapsed_ms += ms;
                    let mut plot = db
                        .plots
                        .into_iter()
                        .next()
                        .ok_or_else(|| "empty plot".to_string())?;
                    name_traces(&doc, &mut plot);
                    runs.push((name, plot, gen));
                }
                if let Some((_, plot, gen)) = runs.iter().find(|(n, _, _)| *n == name) {
                    checked.push(check_spec(spec, plot, &gen.ammeter_branches));
                }
            }
            let model_notes = runs.first().map(|(_, _, gen)| gen.model_notes.clone());
            // An empty spec file verifies nothing, so it must not read as a pass.
            let all_pass = !checked.is_empty() && checked.iter().all(|r| r.pass);
            let rows: Vec<Value> = checked
                .iter()
                .map(|r| {
                    json!({
                        "name": r.name,
                        "expression": r.expression,
                        "measured_min": r.measured.map(|m| m.min),
                        "measured_max": r.measured.map(|m| m.max),
                        "formatted": r.measured_text(),
                        "min": r.min,
                        "max": r.max,
                        "pass": r.pass,
                        "diagnostic": r.diagnostic,
                    })
                })
                .collect();
            Ok(json!({
                "all_pass": all_pass,
                "elapsed_ms": elapsed_ms,
                "specs": rows,
                "parts_not_simulated_as_themselves": model_notes.unwrap_or_default(),
            }))
        }
        "check_model_library" => {
            let file = args["library"].as_str().unwrap_or_default();
            let path = super::resolve_scoped_path(workspace_root, file)?;
            let may_read =
                |p: &Path| super::resolve_scoped_path(workspace_root, &p.to_string_lossy()).is_ok();
            let part = args.get("part").and_then(Value::as_str);
            let report = crate::library::report(&path, part, &may_read)?;
            serde_json::to_value(report).map_err(|e| e.to_string())
        }
        "propose_kicad_patch" => {
            let sch = project(workspace_root, args)?;
            let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
            let patch_arr = args
                .get("patches")
                .and_then(Value::as_array)
                .ok_or_else(|| "missing required `patches` array".to_string())?;

            let mut sym_patches = Vec::new();
            for item in patch_arr {
                let refdes = item
                    .get("reference")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "patch item missing `reference`".to_string())?;
                let prop = item
                    .get("property")
                    .and_then(Value::as_str)
                    .unwrap_or("Value");
                let new_val = item
                    .get("new_value")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "patch item missing `new_value`".to_string())?;
                let comp = doc
                    .components
                    .iter()
                    .find(|c| c.reference.eq_ignore_ascii_case(refdes))
                    .ok_or_else(|| format!("component `{refdes}` not found in schematic"))?;
                sym_patches.push(SymbolPatch::SetProperty {
                    symbol_uuid: comp.uuid.clone(),
                    property_name: prop.to_string(),
                    new_value: new_val.to_string(),
                });
            }
            let files: Vec<Value> = plan_project_patches(&doc, &sym_patches)
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(|f| json!({ "target_file": f.path.display().to_string(), "diff": f.diff }))
                .collect();
            Ok(json!({ "written_to_disk": false, "files": files }))
        }
        "design_calculator" => {
            let kind = args
                .get("kind")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing `kind`".to_string())?;
            let params = args.get("params").cloned().unwrap_or_else(|| json!({}));
            // What it is for has to be said. A usual value is only taken for the rest.
            let (needs, may): (&[&str], &[&str]) = match kind {
                "voltage_divider" => (&["v_in", "v_out"], &["r_total", "series"]),
                "buck_converter" => (
                    &["v_in", "v_out", "i_out"],
                    &["f_sw_hz", "ripple_ratio", "v_ripple"],
                ),
                "opamp_gain" => (&["target_gain"], &["inverting", "r_in", "series"]),
                "pcb_trace" => (&["current_a"], &["temp_rise_c", "copper_oz", "external"]),
                _ => (&[], &["target_fc_hz", "r_ohm", "c_farad"]),
            };
            let given = params.as_object().into_iter().flat_map(|p| p.keys());
            if let Some(odd) = given
                .map(String::as_str)
                .find(|k| !needs.contains(k) && !may.contains(k))
            {
                return Err(format!(
                    "{kind} doesn't use `{odd}`. It takes {}",
                    [needs, may].concat().join(", ")
                ));
            }
            if let Some(missing) = needs.iter().find(|k| params.get(**k).is_none()) {
                return Err(format!("{kind} needs `{missing}`"));
            }
            let num = |k: &str, d: f64| params.get(k).and_then(Value::as_f64).unwrap_or(d);
            let series = match params.get("series").and_then(Value::as_str) {
                Some("E96" | "e96") => ESeries::E96,
                Some("E12" | "e12") => ESeries::E12,
                _ => ESeries::E24,
            };
            match kind {
                "rc_filter" => {
                    let fc = params.get("target_fc_hz").and_then(Value::as_f64);
                    serde_json::to_value(calc_rc_filter(
                        num("r_ohm", 0.0),
                        num("c_farad", 0.0),
                        fc,
                    )?)
                    .map_err(|e| e.to_string())
                }
                "voltage_divider" => serde_json::to_value(calc_voltage_divider(
                    num("v_in", 12.0),
                    num("v_out", 3.3),
                    num("r_total", 20_000.0),
                    series,
                )?)
                .map_err(|e| e.to_string()),
                "buck_converter" => serde_json::to_value(calc_buck_converter(
                    num("v_in", 12.0),
                    num("v_out", 3.3),
                    num("i_out", 2.0),
                    num("f_sw_hz", 500_000.0),
                    num("ripple_ratio", 0.30),
                    num("v_ripple", 0.02),
                )?)
                .map_err(|e| e.to_string()),
                "opamp_gain" => serde_json::to_value(calc_opamp_gain(
                    num("target_gain", 10.0),
                    params
                        .get("inverting")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    num("r_in", 10_000.0),
                    series,
                )?)
                .map_err(|e| e.to_string()),
                "pcb_trace" => serde_json::to_value(calc_pcb_trace(
                    num("current_a", 2.0),
                    num("temp_rise_c", 10.0),
                    num("copper_oz", 1.0),
                    params
                        .get("external")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                )?)
                .map_err(|e| e.to_string()),
                other => Err(format!("unknown calculator kind `{other}`")),
            }
        }
        other => Err(format!("unknown MCP tool `{other}`")),
    }
}

/// Tools of the layout say what their best fix does elsewhere.
pub fn side_effects(
    workspace_root: &Path,
    name: &str,
    args: &Value,
    found: &mut Value,
) -> Result<(), String> {
    if !name.starts_with("analyze_") {
        return Ok(());
    }
    // One that needs no project has no fixes either.
    project(workspace_root, args).map_or(Ok(()), |sch| crate::effects::settle(&sch, found))
}
