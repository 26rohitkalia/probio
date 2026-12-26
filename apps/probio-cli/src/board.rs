//! What the copper of a board adds to the circuit on it, on the command line and over MCP.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use probio_kicad::accepted::{standing, Accepted, Finding, Standing};
use probio_kicad::{load_hierarchical_schematic, SchematicDocument};
use probio_sim::checks::BoardFlows;
use probio_sim::copper::cooling::{BoardHeat, Pulse, Surroundings};
use probio_sim::copper::crosstalk::{CrosstalkQuestion, CrosstalkReport};
use probio_sim::copper::emission::{
    EmissionQuestion, EmissionReport, EmissionStudy, GivenSignal, Standard,
};
use probio_sim::copper::impedance::{
    choices, judge, ImpedanceQuestion, ImpedanceReport, NetChoice,
};
use probio_sim::copper::insulation;
use probio_sim::copper::memory::{MemoryQuestion, MemoryReport};
use probio_sim::copper::pairs::{PairKind, PairQuestion, PairReport};
use probio_sim::copper::review::{rank, review_all, Area, AreaReview, Judged, Reviewed, Tried};
use probio_sim::copper::signal_path::{Element, ElementKind};
use probio_sim::copper::supply::{loads, Load, Need, SupplyCopper};
use probio_sim::copper::switching::{improve, inspect, rail_volts, stages, Given, LoopVerdict};
use probio_sim::copper::waveform::{WaveQuestion, WaveReport};
use probio_sim::copper::wiring::{Effort, NetReport, Wiring, WiringReport};
use probio_sim::magnetics::{loaded_inductors, CoreReport, Question, Winding};
use probio_sim::yield_bench::{Measure, YieldQuestion, YieldReport};
use probio_sim::{
    discover_environment, Bench, BoardCopper, BoardReport, CircuitLintFinding, DeckOptions,
    SanitizePolicy, VirtualBenchElement, WarmWorkerPool,
};
use serde_json::{json, Value};

/// The board next to a schematic, as part of its circuit.
pub fn wiring(
    sch: &Path,
    doc: &SchematicDocument,
    copper: Option<&BoardCopper>,
) -> Result<Wiring, String> {
    let copper = copper.ok_or_else(|| {
        format!(
            "there is no readable {} next to the schematic",
            sch.with_extension("kicad_pcb").display()
        )
    })?;
    if !copper.layout.unfilled.is_empty() {
        let nets: Vec<&str> = copper
            .layout
            .unfilled
            .iter()
            .filter_map(|n| copper.layout.nets.get(*n).map(String::as_str))
            .collect();
        eprintln!(
            "warning: zones without a fill are left out ({}). Fill them in KiCad (B) and save.",
            nets.join(", ")
        );
    }
    Wiring::of(doc, copper, Effort::default(), &mut |_| true)
        .ok_or_else(|| "the copper could not be put on a grid".to_string())
}

/// The report, or only one net of it.
pub fn report(wiring: &Wiring, net: Option<&str>) -> Result<WiringReport, String> {
    let mut report = wiring.report();
    if let Some(net) = net {
        report.nets.retain(|n| n.net == net);
        if report.nets.is_empty() {
            return Err(format!("no copper joins two parts on `{net}`"));
        }
    }
    Ok(report)
}

pub fn print(report: &WiringReport) {
    if !report.stackup_from_board {
        println!("The board has no stackup: 1 oz copper at equal distances in FR-4 was assumed.");
    }
    println!(
        "Fast edges, on a grid of {:.2} mm. Every line is from the first part of its net.",
        report.grid_mm
    );
    for NetReport {
        net,
        from,
        places,
        picofarads,
    } in &report.nets
    {
        let pf = picofarads.map_or(String::new(), |c| format!(", {c:.1} pF to ground"));
        println!("{net} from {from}{pf}");
        for p in places {
            let nh = p
                .nanohenries
                .map_or(String::new(), |l| format!("  {l:8.2} nH"));
            println!("  {:<10} {:9.3} mΩ{nh}", p.part, p.milliohms);
        }
    }
    for net in &report.not_routed {
        println!("not routed, treated as ideal: {net}");
    }
    for c in &report.capacitors {
        println!(
            "{:<10} simulated with {:.3} of {:.3} µF: DC voltage, temperature and age",
            c.part,
            c.farads * 1e6,
            c.nominal_f * 1e6
        );
    }
}

/// Every power stage of a circuit, or only `stage`: its switching loop on the board, how far that
/// may ring, and with `fixes`, what would make it smaller.
pub fn switching(
    doc: &SchematicDocument,
    copper: Option<&BoardCopper>,
    stage: Option<&str>,
    given: &Given,
    fixes: bool,
) -> Result<Vec<Value>, String> {
    let found = stages(doc);
    let names: Vec<String> = found.iter().map(|s| s.name.clone()).collect();
    let mut out = Vec::new();
    for s in found.iter().filter(|s| stage.map_or(true, |n| n == s.name)) {
        let given = Given {
            rail_volts: given.rail_volts.or_else(|| rail_volts(doc, s)),
            ..*given
        };
        let report = inspect(doc, copper, s, &given, &mut |_| true).ok_or("stopped")?;
        let tried = copper
            .filter(|_| fixes)
            .and_then(|c| improve(doc, c, &report, &given, &mut |_| true))
            .unwrap_or_default();
        let net = |id: usize| doc.nets.get(id).map(|n| n.name.as_str());
        let fixes: Vec<Value> = tried
            .iter()
            .map(|f| {
                json!({
                    "do": f.describe(), "nanohenries": f.nanohenries,
                    "ringing": f.ringing, "verdict": f.verdict, "proposal": f.proposal,
                })
            })
            .collect();
        out.push(json!({
            "stage": s.name, "kind": s.kind, "upper": s.upper, "lower": s.lower,
            "rail": net(s.rail.0 as usize), "switch_net": net(s.switch.0 as usize),
            "verdict": report.verdict, "headline": report.headline,
            "because": report.because, "todo": report.todo,
            "target_nh": report.target_nh,
            "copper": report.copper.as_ref().map(|c| json!({
                "nanohenries": c.nanohenries, "in_vias_nh": c.in_vias,
                "milliohms": c.milliohms, "by_net": c.pieces,
                "capacitors": c.capacitors, "middle_mm": c.middle,
            })),
            "ringing_estimate": report.ringing,
            "assumed": {
                "edge_ns": report.switches.edge_ns, "edge_is_a_guess": report.switches.edge_assumed,
                "node_pf": report.switches.node_pf, "node_is_a_guess": report.switches.node_assumed,
                "leads_nh": report.switches.bodies_nh,
            },
            "rating": report.rating,
            "snubber": report.snubber.map(|(ohm, farad)| json!({ "ohm": ohm, "farad": farad })),
            "fixes": fixes,
        }));
    }
    match (stage, out.is_empty()) {
        (Some(s), true) => Err(format!(
            "there is no power stage `{s}`. Found: {}",
            if names.is_empty() {
                "none".to_string()
            } else {
                names.join(", ")
            }
        )),
        _ => Ok(out),
    }
}

pub fn print_switching(loops: &[Value]) {
    if loops.is_empty() {
        println!("No switching regulator or half bridge was found.");
    }
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    for l in loops {
        println!("{}: {}", text(&l["stage"]), text(&l["headline"]));
        for key in ["because", "todo"] {
            if !text(&l[key]).is_empty() {
                println!("  {}", text(&l[key]));
            }
        }
        for f in l["fixes"].as_array().into_iter().flatten() {
            let nh = f["nanohenries"].as_f64().unwrap_or_default();
            println!("  → {}: {nh:.1} nH", text(&f["do"]));
        }
    }
}

/// Which supplies to judge, and by what.
pub struct SupplyAsk<'a> {
    pub part: Option<&'a str>,
    pub net: Option<&'a str>,
    pub volts: Option<f64>,
    pub share: f64,
    pub amps: f64,
    pub up_to_hz: f64,
    /// Also try more capacitors.
    pub fixes: bool,
    /// Solve no more than this many. The rest is only named.
    pub most: usize,
}

/// What each chip sees of its supply, and which capacitors would help.
pub fn supply(
    doc: &SchematicDocument,
    copper: Option<&BoardCopper>,
    ask: &SupplyAsk,
) -> Result<Value, String> {
    Need::asked(ask.volts.unwrap_or(1.0), ask.share, ask.amps, ask.up_to_hz)?;
    let found: Vec<_> = loads(doc)
        .into_iter()
        .filter(|l| ask.part.map_or(true, |p| p == l.part) && ask.net.map_or(true, |n| n == l.net))
        .collect();
    if found.is_empty() && (ask.part.is_some() || ask.net.is_some()) {
        let known: Vec<String> = loads(doc)
            .iter()
            .map(|l| format!("{} on {}", l.part, l.net))
            .collect();
        return Err(format!(
            "no such chip on a supply. Found: {}",
            if known.is_empty() {
                "none".to_string()
            } else {
                known.join(", ")
            }
        ));
    }
    let solve = |load: &Load, volts: f64| -> Result<Value, String> {
        let need = Need::asked(volts, ask.share, ask.amps, ask.up_to_hz)?;
        let solved = SupplyCopper::new(doc, copper, load, Some(volts), &mut |_| true)
            .ok_or("the supply could not be solved")?
            .with_planes(copper);
        let r = solved.judge(need);
        let fixes: Vec<Value> = copper
            .filter(|_| ask.fixes)
            .and_then(|c| solved.improve(c, need, &mut |_| true))
            .unwrap_or_default()
            .iter()
            .map(|f| {
                json!({
                    "do": f.text, "farads": f.farads, "verdict": f.verdict,
                    "highest": f.weakest, "pads_mm": f.outline, "proposal": f.proposal,
                })
            })
            .collect();
        Ok(json!({
            "part": r.part, "net": r.net, "volts": volts, "verdict": r.verdict,
            "headline": r.headline, "because": r.because, "todo": r.todo,
            "target_ohm": r.target_ohm, "band_hz": r.band_hz, "highest": r.weakest,
            "holds_to_hz": r.holds_to_hz, "capacitors": r.capacitors,
            "unrouted": r.unrouted, "source": r.source, "plane_pf": r.plane_pf,
            "planes_to_hz": r.planes_to_hz, "planes_resonate_hz": r.planes_resonate_hz,
            "chip_at_mm": r.middle, "fixes": fixes,
        }))
    };
    let (mut asked, mut others) = (Vec::new(), Vec::new());
    for load in &found {
        let volts = ask.volts.or(load.volts);
        let why = if volts.is_none() {
            Some("its voltage is not known: give it as volts")
        } else if asked.len() >= ask.most {
            Some("not solved yet: ask for it by part and net")
        } else {
            None
        };
        let (Some(volts), None) = (volts, why) else {
            others.push(json!({ "part": load.part, "net": load.net, "why": why }));
            continue;
        };
        asked.push((load, volts));
    }
    // Two at a time, as each of them waits for memory about as much as it works.
    let mut supplies = Vec::with_capacity(asked.len());
    let solve = &solve;
    for two in asked.chunks(2) {
        let solved: Vec<_> = std::thread::scope(|s| {
            let running: Vec<_> = two
                .iter()
                .map(|&(load, volts)| s.spawn(move || solve(load, volts)))
                .collect();
            running
                .into_iter()
                .map(|r| r.join().unwrap_or_else(|p| std::panic::resume_unwind(p)))
                .collect()
        });
        for one in solved {
            supplies.push(one?);
        }
    }
    Ok(json!({
        "supplies": supplies,
        "others": others,
        "assumed": {
            "ripple": ask.share, "step_a": ask.amps,
            "source": "20 mΩ and 100 nH for the part that feeds a supply",
            "capacitors": "capacitance under DC bias from value, case and rating, for several manufacturers",
        },
    }))
}

pub fn print_supply(found: &Value) {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let all = |key: &str| found[key].as_array().cloned().unwrap_or_default();
    if all("supplies").is_empty() && all("others").is_empty() {
        println!("No chip on a named supply was found.");
    }
    for s in all("supplies") {
        println!(
            "{} on {}: {}",
            text(&s["part"]),
            text(&s["net"]),
            text(&s["headline"])
        );
        for key in ["because", "todo"] {
            if !text(&s[key]).is_empty() {
                println!("  {}", text(&s[key]));
            }
        }
        for f in s["fixes"].as_array().into_iter().flatten() {
            let times = f["highest"]["times"].as_f64().unwrap_or_default();
            println!("  → {}: {times:.1} times the target", text(&f["do"]));
        }
    }
    for o in all("others") {
        println!(
            "{} on {}: {}",
            text(&o["part"]),
            text(&o["net"]),
            text(&o["why"])
        );
    }
}

/// What every layout tool says about the board next to a schematic, with what a run sent through it.
pub fn review_layout(
    sch: &Path,
    doc: &SchematicDocument,
    run: Option<&crate::SimRun>,
) -> Result<Vec<AreaReview>, String> {
    let (_, copper) = crate::board_facts(sch)?;
    let copper = copper.ok_or("there is no board next to this schematic")?;
    let of = Reviewed {
        tried: Tried::NOTHING,
        doc,
        copper: &copper,
        flows: run.map(|r| &r.checks.flows),
        plot: run.map(|r| &r.plot),
        given: &crate::assumptions(sch)?,
    };
    Ok(review_all(of))
}

/// The finding of a check, as the app words it.
fn of_check(f: &CircuitLintFinding) -> Finding {
    Finding {
        source: "Checks".into(),
        headline: format!("{}: {}", f.reference, f.headline),
        because: f.explanation.clone(),
        verdict: if f.severity == "ERROR" {
            "bad"
        } else {
            "risky"
        }
        .into(),
    }
}

fn of_layout(j: &Judged) -> Finding {
    Finding {
        source: j.area.name().into(),
        headline: j.headline.clone(),
        because: j.because.clone(),
        verdict: match j.verdict {
            LoopVerdict::Bad => "bad",
            LoopVerdict::Risky => "risky",
            _ => "open",
        }
        .into(),
    }
}

pub fn has_problem(checks: &BoardReport) -> bool {
    checks.findings.iter().any(|f| f.severity == "ERROR")
}

/// Take out the findings that the project accepts, and give them back.
pub fn take_accepted(
    findings: &mut Vec<CircuitLintFinding>,
    areas: &mut [AreaReview],
    all: &[Accepted],
) -> Vec<Accepted> {
    let mut out = Vec::new();
    let mut is_accepted = |finding: &Finding| {
        let Standing::Accepted(a) = standing(all, finding) else {
            return false;
        };
        out.push(a.clone());
        true
    };
    findings.retain(|f| !is_accepted(&of_check(f)));
    for a in areas {
        a.judged
            .retain(|j| j.verdict == LoopVerdict::Good || !is_accepted(&of_layout(j)));
    }
    out
}

pub fn print_accepted(all: &[Accepted]) {
    if all.is_empty() {
        return;
    }
    println!("\nAccepted:");
    for a in all {
        println!("  {}  ({})", a.finding.headline, a.finding.source);
        println!("        {}", a.reason);
    }
}

pub fn print_layout(areas: &[AreaReview]) {
    println!("\nLayout:");
    let mut all: Vec<_> = areas.iter().flat_map(|a| &a.judged).collect();
    all.sort_by_key(|j| rank(j.verdict));
    for j in all {
        println!(
            "  {:<5} {}  ({})",
            word(j.verdict),
            j.headline,
            j.area.name()
        );
        for text in [&j.because, &j.todo] {
            if !text.is_empty() && j.verdict != LoopVerdict::Good {
                println!("        {text}");
            }
        }
    }
    for a in areas {
        for text in &a.left_out {
            println!("  Not evaluated: {}: {text}", a.name);
        }
    }
}

fn word(verdict: LoopVerdict) -> &'static str {
    match verdict {
        LoopVerdict::Bad => "BAD",
        LoopVerdict::Risky => "RISK",
        LoopVerdict::Open => "?",
        LoopVerdict::Good => "ok",
    }
}

/// The tool that has the details of an area.
fn tool(area: Area) -> &'static str {
    match area {
        Area::Pairs => "analyze_pairs",
        Area::Crosstalk => "analyze_crosstalk",
        Area::Emissions => "analyze_emissions",
        Area::Heat => "analyze_heat",
        Area::Switching => "analyze_switching",
        Area::Supplies => "analyze_supply",
        Area::Distances => "review_design",
    }
}

/// Write the distances that the project asks for to the rules of its board. Says what was written.
pub fn write_rules(
    sch: &Path,
    doc: &SchematicDocument,
    run: Option<&crate::SimRun>,
) -> Result<String, String> {
    let (_, copper) = crate::board_facts(sch)?;
    let copper = copper.ok_or("there is no board next to this schematic")?;
    let given = crate::assumptions(sch)?;
    let plot = run.map(|r| &r.plot);
    insulation::judge_while(doc, &copper, plot, &given, &mut || true)
        .ok_or_else(|| "stopped".to_string())
        .and_then(|found| insulation::write_rules(&sch.with_extension("kicad_dru"), &found))
}

/// The checks of a run and the judgements of the layout in one list, worst first.
pub fn design_review(sch: &Path, doc: &SchematicDocument, stop: &str) -> Result<Value, String> {
    let ran = crate::run_sim_for_doc(sch, doc, &over_time(stop)?, None, false);
    let (mut run, failed) = match ran {
        Ok(run) => (Some(run), None),
        Err(e) => (None, Some(e)),
    };
    let (mut areas, no_layout) = match review_layout(sch, doc, run.as_ref()) {
        Ok(areas) => (areas, None),
        Err(e) => (Vec::new(), Some(e)),
    };
    if let (Some(e), Some(_)) = (&failed, &no_layout) {
        return Err(e.clone());
    }
    let mut nothing = Vec::new();
    let accepted = take_accepted(
        run.as_mut()
            .map_or(&mut nothing, |r| &mut r.checks.findings),
        &mut areas,
        &crate::accepted_findings(sch)?,
    );
    let (mut found, mut fine, mut left_out) = (Vec::new(), Vec::new(), Vec::new());
    for f in run.iter().flat_map(|r| &r.checks.findings) {
        let level = match f.severity.as_str() {
            "ERROR" => LoopVerdict::Bad,
            "INFO" => continue,
            _ => LoopVerdict::Risky,
        };
        let row = json!({
            "verdict": level, "part": f.reference, "headline": f.headline,
            "because": f.explanation, "todo": f.fix, "basis": f.basis, "tool": "run_simulation",
        });
        found.push((rank(level), row));
    }
    for j in areas.iter().flat_map(|a| &a.judged) {
        if j.verdict == LoopVerdict::Good {
            fine.push(j.headline.clone());
            continue;
        }
        let mut row = json!({
            "verdict": j.verdict, "headline": j.headline, "because": j.because,
            "todo": j.todo, "tool": tool(j.area),
        });
        for (key, v) in [("part", &j.part), ("net", &j.net)] {
            if let Some(v) = v {
                row[key] = json!(v);
            }
        }
        found.push((rank(j.verdict), row));
    }
    found.sort_by_key(|(rank, _)| *rank);
    let count = |r: u8| found.iter().filter(|(rank, _)| *rank == r).count();
    let (bad, risky, open) = (count(0), count(1), count(2));
    let checks = run.iter().flat_map(|r| &r.checks.coverage);
    left_out.extend(checks.flat_map(|c| c.skipped.iter().map(|s| format!("{}: {s}", c.title))));
    left_out.extend(areas.iter().flat_map(|a| {
        let name = a.name;
        a.left_out.iter().map(move |s| format!("{name}: {s}"))
    }));
    let notes = run
        .iter()
        .flat_map(|r| crate::describe_notes(&r.model_notes));
    Ok(json!({
        "verdict": if bad > 0 { "bad" } else if risky > 0 { "risky" } else if open > 0 || failed.is_some() || no_layout.is_some() { "open" } else { "good" },
        "headline": format!("{bad} problems, {risky} risks, {open} undetermined, {} passed", fine.len()),
        "found": found.into_iter().map(|(_, row)| row).collect::<Vec<_>>(),
        "accepted": accepted, "fine": fine, "left_out": left_out,
        "simulation_failed": failed, "layout_not_judged": no_layout,
        "parts_not_simulated_as_themselves": notes.collect::<Vec<_>>(),
    }))
}

/// How warm the board and its parts get with what a run of `stop` seconds sends through them, and
/// with `fixes`, what would cool the hottest.
pub fn heat(
    sch: &Path,
    doc: &SchematicDocument,
    [air_c, limit_c]: [Option<f64>; 2],
    watts: BTreeMap<String, f64>,
    stop: &str,
    fixes: bool,
    pulse: Pulse,
) -> Result<Value, String> {
    let pulse = pulse.checked()?;
    let (_, copper) = crate::board_facts(sch)?;
    let copper = copper.ok_or("there is no .kicad_pcb with a board beside the schematic")?;
    let is_on = |p: &str| copper.layout.footprints.iter().any(|f| f.reference == p);
    if let Some(p) = watts.keys().find(|p| !is_on(p)) {
        return Err(format!("{p} is not on the board"));
    }
    let mut around = Surroundings::given(&crate::assumptions(sch)?);
    around.air_c = air_c.unwrap_or(around.air_c);
    around.limit_c = limit_c.unwrap_or(around.limit_c);
    around.watts.extend(watts);
    around.watts.retain(|p, _| is_on(p));
    let around = around.checked()?;
    let config = over_time(stop)?;
    let (flows, not_run) = match crate::run_sim_for_doc(sch, doc, &config, None, false) {
        Ok(run) => (run.checks.flows, None),
        Err(e) if !around.watts.is_empty() => (BoardFlows::default(), Some(e)),
        Err(e) => return Err(format!("{e}. Give the heat of parts to do without a run")),
    };
    let solved = BoardHeat::new(doc, &copper, &flows, around.clone());
    let r = &solved.report;
    let found = if fixes {
        solved.improve(&mut |_| true).unwrap_or_default()
    } else {
        Vec::new()
    };
    let fixes: Vec<Value> = found
        .iter()
        .map(|f| json!({ "do": f.text, "hottest_c": f.c, "verdict": f.verdict, "proposal": f.proposal }))
        .collect();
    Ok(json!({
        "verdict": r.verdict, "headline": r.headline, "because": r.because, "todo": r.todo,
        "watts": r.watts, "copper_watts": r.copper_watts, "parts": r.parts, "tracks": r.tracks,
        "heat_not_known": r.unknown, "fixes": fixes, "simulation_failed": not_run,
        "over_time": solved.in_time(pulse),
        "assumed": {
            "air_c": around.air_c, "air": "still, on both sides of the board",
            "off_by": "about 15 % of the warming, from comparisons with published measurements",
        },
    }))
}

fn over_time(stop: &str) -> Result<probio_sim::AnalysisConfig, String> {
    crate::build_analysis(&crate::AnalysisFlags {
        kind: crate::CliAnalysis::Tran,
        stop,
        start: "0",
        max_step: None,
        uic: false,
        f_start: "10",
        f_stop: "1Meg",
        points: 35,
    })
}

/// Evaluate an inductor by its current in a simulation.
pub fn inductor(
    sch: &Path,
    doc: &SchematicDocument,
    question: &Question,
    stop: &str,
) -> Result<CoreReport, String> {
    let config = over_time(stop)?;
    let run = crate::run_sim_for_doc(sch, doc, &config, None, false)?;
    question.answer(&loaded_inductors(doc, &run.plot, &run.ammeters))
}

pub fn print_inductor(r: &CoreReport) {
    println!("{}", r.headline);
    for line in [&r.because, &r.todo].into_iter().chain(&r.notes) {
        if !line.is_empty() {
            println!("  {line}");
        }
    }
    let line = |w: &Winding| {
        format!(
            "{:<12} {:<5} {:>4} turns  gap {:.2} mm  {:>4.0} mT  {:>7.3} W  {:>4.0} °C",
            w.core,
            w.material,
            w.turns,
            w.gap_mm,
            w.peak_t * 1e3,
            w.core_w + w.winding_w,
            w.temp_c
        )
    };
    if let Some(w) = &r.winding {
        println!("  {}", line(w));
    }
    if !r.choices.is_empty() {
        println!("  The smallest suitable cores:");
    }
    for w in &r.choices {
        println!("  → {}", line(w));
    }
}

pub fn measure(name: &str) -> Result<Measure, String> {
    serde_json::from_value(Value::from(name.to_ascii_lowercase()))
        .map_err(|_| format!("`{name}` can't be measured: use rms, avg, vpp, max or min"))
}

/// `R1=0.1`
pub fn tolerance(text: &str) -> Result<(String, f64), String> {
    text.split_once('=')
        .and_then(|(part, pct)| {
            let pct = pct.trim().trim_end_matches('%').trim().parse().ok()?;
            Some((part.trim().to_string(), pct))
        })
        .ok_or_else(|| format!("`{text}` is not a tolerance: write it as R1=0.1"))
}

/// How many boards miss a limit, over simulations with varied parts.
pub fn yield_of(
    sch: &Path,
    doc: &SchematicDocument,
    question: &YieldQuestion,
    stop: &str,
) -> Result<YieldReport, String> {
    let env = discover_environment();
    let worker = env
        .worker_bin_path
        .ok_or("probio-sim-worker binary not found (run `probio doctor`)")?;
    let project_dir = sch.parent().map(Path::to_path_buf);
    let roots: Vec<_> = project_dir.iter().cloned().collect();
    let (loads, _) = crate::board_facts(sch)?;
    let opts = DeckOptions {
        virtual_bench: loads
            .into_iter()
            .map(VirtualBenchElement::ChipLoad)
            .collect(),
        sanitize_policy: SanitizePolicy {
            allowed_roots: roots.clone(),
            project_dir: project_dir.clone(),
            allow_osdi: false,
        },
        ..DeckOptions::default()
    };
    let pool = WarmWorkerPool::spawn(
        &worker,
        env.libngspice_path.as_deref(),
        project_dir.as_deref(),
        &roots,
        None,
    )
    .map_err(|e| e.to_string())?;
    Bench {
        doc,
        opts: &opts,
        analysis: &over_time(stop)?,
        pool: &pool,
        cancel: &AtomicBool::new(false),
    }
    .yield_of(question, |_| {})
}

/// `usb-high` as a kind of pair.
pub fn pair_kind(name: &str) -> Result<PairKind, String> {
    PairKind::named(&name.replace('-', "_")).ok_or_else(|| {
        format!("{name} is not a known interface. Known: usb-high, usb-full, ethernet-1000, ethernet-100, can, lvds, usb-super, pcie, sata, hdmi, display-port, mipi")
    })
}

/// The pairs of a board, and one of them in detail.
pub fn pairs(sch: &Path, question: &PairQuestion) -> Result<PairReport, String> {
    let doc = load_hierarchical_schematic(sch).map_err(|e| e.to_string())?;
    let (_, copper) = crate::board_facts(sch)?;
    let copper = copper.ok_or("there is no board next to this schematic")?;
    let question = PairQuestion {
        given: crate::assumptions(sch)?,
        ..question.clone()
    };
    probio_sim::copper::pairs::judge(&doc, &copper, &question)
}

pub fn waveform(sch: &Path, question: &WaveQuestion) -> Result<WaveReport, String> {
    let doc = load_hierarchical_schematic(sch).map_err(|e| e.to_string())?;
    let (_, copper) = crate::board_facts(sch)?;
    let copper = copper.ok_or("there is no board next to this schematic")?;
    let question = WaveQuestion {
        given: crate::assumptions(sch)?,
        ..question.clone()
    };
    probio_sim::copper::waveform::judge(&doc, &copper, &question)
}

pub fn print_waveform(r: &WaveReport) {
    println!("{}: {}", r.net, r.headline);
    for line in [&r.because, &r.todo] {
        if !line.is_empty() {
            println!("  {line}");
        }
    }
    let ohm = |z: Option<f64>| z.map_or_else(|| "-".to_string(), |z| format!("{z:.0}"));
    println!(
        "  Driver {} pin {}, {}: {:.2} V, {} Ω up, {} Ω down, 20 to 80 % in {:.2} ns",
        r.driver.part,
        r.driver.pin,
        r.driver.model.as_deref().unwrap_or("assumed"),
        r.supply_v,
        ohm(r.driver_ohm[0]),
        ohm(r.driver_ohm[1]),
        r.rise_ns
    );
    for [model, about] in &r.driver.choices {
        println!("    {model}  {about}");
    }
    for x in &r.receivers {
        let finding = if x.finding.is_empty() {
            "clean"
        } else {
            &x.finding
        };
        println!(
            "  {} pin {}: {finding}; {:.2} V above, {:.2} V below, after {:.2} ns",
            x.at.part, x.at.pin, x.over_v, x.under_v, x.delay_ns
        );
    }
    if let Some(f) = &r.fix {
        println!("  → {}: {:.2} V above the supply", f.text, f.over_v);
    }
    for n in &r.notes {
        println!("  {n}");
    }
}

pub fn memory(sch: &Path, question: &MemoryQuestion) -> Result<MemoryReport, String> {
    let doc = load_hierarchical_schematic(sch).map_err(|e| e.to_string())?;
    let (_, copper) = crate::board_facts(sch)?;
    let copper = copper.ok_or("there is no board next to this schematic")?;
    let question = MemoryQuestion {
        given: crate::assumptions(sch)?,
        ..question.clone()
    };
    probio_sim::copper::memory::judge(&doc, &copper, &question)
}

pub fn print_memory(r: &MemoryReport) {
    println!("{} on {}: {}", r.memory, r.controller, r.headline);
    for line in [&r.because, &r.todo] {
        if !line.is_empty() {
            println!("  {line}");
        }
    }
    let mark = |is_guess: bool| if is_guess { "?" } else { "" };
    println!(
        "  {}{} at {} MT/s{}, {} Ω{} in the memory",
        r.kind_name,
        mark(r.is_kind_guess),
        r.rate,
        mark(r.is_rate_guess),
        r.odt_ohm,
        mark(r.is_odt_guess)
    );
    let ps = |v: Option<f64>| v.map_or_else(|| "-".to_string(), |v| format!("{v:.0}"));
    for l in r.lanes.iter().chain(&r.address) {
        println!(
            "  {}: strobe or clock {} ps, halves {} ps apart, nets spread over {} ps",
            l.name,
            ps(l.strobe_ps),
            ps(l.strobe_skew_ps),
            ps(l.spread_ps)
        );
        for b in &l.bits {
            let margin = b.margin_ps.map_or_else(String::new, |m| {
                format!(", margins {:.0} and {:.0} ps", m[0], m[1])
            });
            println!(
                "    {:<8} {:>6.1} mm, {} vias, {:>5} ps after{margin}",
                b.name,
                b.mm,
                b.vias,
                ps(b.late_ps)
            );
        }
    }
    for n in &r.notes {
        println!("  {n}");
    }
}

pub fn print_pairs(r: &PairReport) {
    println!("{}", r.row.headline);
    for line in [&r.because, &r.todo] {
        if !line.is_empty() {
            println!("  {line}");
        }
    }
    for c in &r.checks {
        let limit = if c.limit.is_empty() {
            String::new()
        } else {
            format!(" (asked: {})", c.limit)
        };
        println!(
            "  {:<13} {:<18} {:?}{limit}  {}",
            c.name, c.value, c.verdict, c.text
        );
    }
    for v in &r.vias {
        if let Some([low, high]) = v.window.as_ref().and_then(|w| w.loss_db) {
            println!(
                "  Via of {} in 3D: {low:.2} dB at 5 GHz, {high:.2} dB at 10 GHz",
                v.net
            );
        }
    }
    for f in &r.fixes {
        println!("  → {}", f.text);
    }
    for p in r.pairs.iter().filter(|p| p.net != r.row.net) {
        println!("  Also: {} ({})", p.headline, p.kind_name);
    }
    for n in &r.notes {
        println!("  {n}");
    }
}

/// What its neighbours do to a net.
pub fn crosstalk(sch: &Path, question: &CrosstalkQuestion) -> Result<CrosstalkReport, String> {
    let doc = load_hierarchical_schematic(sch).map_err(|e| e.to_string())?;
    let (_, copper) = crate::board_facts(sch)?;
    let copper = copper.ok_or("there is no board next to this schematic")?;
    let question = CrosstalkQuestion {
        given: crate::assumptions(sch)?,
        ..question.clone()
    };
    probio_sim::copper::crosstalk::judge(&doc, &copper, None, &question)
}

pub fn print_crosstalk(r: &CrosstalkReport) {
    println!("{}", r.headline);
    for line in [&r.because, &r.todo] {
        if !line.is_empty() {
            println!("  {line}");
        }
    }
    for n in &r.neighbours {
        println!(
            "  {:<20} {:>7.1} mV  {:>6.1} mm beside it, {:>5.2} mm apart on {}",
            n.net,
            n.volts * 1e3,
            n.beside_mm,
            n.gap_mm,
            n.layer_name
        );
    }
    for f in &r.fixes {
        println!(
            "  → {}: {:.0} mV instead of {:.0} mV",
            f.text,
            f.volts * 1e3,
            r.volts * 1e3
        );
    }
    for o in r.others.iter().filter(|o| o.net != r.net) {
        println!("  Also {} by {}: {:.0} mV", o.net, o.by, o.volts * 1e3);
    }
    for n in &r.notes {
        println!("  {n}");
    }
}

/// The impedance of a net, and the nets that can be asked about.
pub fn impedance(
    sch: &Path,
    question: &ImpedanceQuestion,
) -> Result<(ImpedanceReport, Vec<NetChoice>), String> {
    let doc = load_hierarchical_schematic(sch).map_err(|e| e.to_string())?;
    let (_, copper) = crate::board_facts(sch)?;
    let copper = copper.ok_or("there is no board next to this schematic")?;
    let question = ImpedanceQuestion {
        given: crate::assumptions(sch)?,
        ..question.clone()
    };
    let report = judge(&doc, &copper, &question)?.with_path(&doc, &copper);
    Ok((report, choices(&doc, &copper)))
}

/// One thing on the way of a signal in a few words.
fn element(e: &Element) -> String {
    match e.kind {
        ElementKind::Pad | ElementKind::Series => e.name.clone(),
        ElementKind::Track => e.ohm.map_or_else(
            || format!("{} {:.1} mm without plane", e.name, e.mm),
            |z| format!("{} {:.1} mm {z:.0} Ω", e.name, e.mm),
        ),
        ElementKind::Via => match e.stub_mm.filter(|s| *s >= 0.05) {
            Some(stub) => format!("via {}, stub {stub:.1} mm", e.name),
            None => format!("via {}", e.name),
        },
    }
}

pub fn print_impedance(r: &ImpedanceReport, nets: &[NetChoice]) {
    println!("{}", r.headline);
    for line in [&r.because, &r.todo] {
        if !line.is_empty() {
            println!("  {line}");
        }
    }
    println!(
        "  {:.1} mm, {:.0} ps{}",
        r.length_mm,
        r.picoseconds,
        r.target_ohm
            .map_or_else(String::new, |z| format!(", target {z:.0} Ω"))
    );
    let some = |v: Option<f64>, digits: usize| {
        v.map_or_else(|| "-".to_string(), |v| format!("{v:.digits$}"))
    };
    if !r.path.is_empty() {
        let way: Vec<String> = r.path.iter().map(element).collect();
        println!("  {}", way.join(" → "));
    }
    for s in r.sections.iter().take(10) {
        println!(
            "  {:<8} {:>5.2} mm wide  {:>6.1} mm long  {:>6} Ω  plane {:>5} mm away  gap {:>5}",
            s.layer_name,
            s.width,
            s.length_mm,
            some(s.ohm, 1),
            some(s.height_mm, 2),
            some(s.gap_mm, 2)
        );
    }
    for f in &r.fixes {
        let blocked = f
            .blocked_by
            .as_ref()
            .map_or_else(String::new, |b| format!(", but {b} is in the way"));
        println!("  → {}{blocked}", f.text);
    }
    for n in &r.notes {
        println!("  {n}");
    }
    let others: Vec<&str> = nets.iter().take(12).map(|n| n.net.as_str()).collect();
    println!("  Nets to ask about: {}", others.join(", "));
}

/// `fcc-b` as a set of limits.
pub fn standard(name: &str) -> Result<Standard, String> {
    let name = name.to_ascii_lowercase().replace('-', "_");
    serde_json::from_value(Value::String(name.clone()))
        .map_err(|_| format!("`{name}` is not a limit. Known: cispr-b, cispr-a, fcc-b, fcc-a"))
}

/// `SCK=8M,3.3,2n` as a net, how often, how much and how fast.
pub fn signal(text: &str) -> Result<(String, GivenSignal), String> {
    let wrong = || format!("`{text}` is not a signal: write it as SCK=8M,3.3,2n");
    let (net, figures) = text.rsplit_once('=').ok_or_else(wrong)?;
    let mut figures = figures.split(',').map(|f| {
        probio_core::value::parse_engineering_value(f.trim())
            .map(|v| v.value)
            .map_err(|_| wrong())
    });
    let given = GivenSignal {
        hertz: figures.next().transpose()?,
        volts: figures.next().transpose()?,
        edge_s: figures.next().transpose()?,
    };
    Ok((net.trim().to_string(), given))
}

/// The most the signals of a board can radiate.
pub fn emissions(
    sch: &Path,
    question: &EmissionQuestion,
    stop: Option<&str>,
) -> Result<EmissionReport, String> {
    let doc = load_hierarchical_schematic(sch).map_err(|e| e.to_string())?;
    let (_, copper) = crate::board_facts(sch)?;
    let copper = copper.ok_or("there is no board next to this schematic")?;
    let run = stop
        .map(|stop| crate::run_sim_for_doc(sch, &doc, &over_time(stop)?, None, false))
        .transpose()?;
    let question = &question.clone().with(&crate::assumptions(sch)?, &doc);
    let study = EmissionStudy::new(&doc, &copper, run.as_ref().map(|r| &r.plot), question)?;
    Ok(study.report(&question.tried))
}

pub fn print_emissions(r: &EmissionReport) {
    println!("{}", r.headline);
    for line in [&r.because, &r.todo] {
        if !line.is_empty() {
            println!("  {line}");
        }
    }
    for n in r.nets.iter().take(10) {
        println!(
            "  {:<20} {:6.1} dBµV/m at {:4.0} MHz, limit {:4.1}, layout adds {:4.1} dB, {:4.0} mm",
            n.signal.net,
            n.level_db,
            n.at_hertz / 1e6,
            n.limit_db,
            n.layout_db,
            n.length_mm
        );
        for c in n.causes.iter().filter(|c| c.share > 0.05).take(4) {
            println!("      {:3.0} %  {}", c.share * 100.0, c.text);
        }
    }
    for f in &r.fixes {
        println!(
            "  → {}: {:.1} dBµV/m, limit {:.0}",
            f.text, f.level_db, f.limit_db
        );
    }
    if !r.unknown.is_empty() {
        println!("  Frequency not known: {}", r.unknown.join(", "));
    }
    for n in &r.notes {
        println!("  {n}");
    }
}

pub fn print_yield(r: &YieldReport) {
    let s = &r.study;
    println!("{}", s.headline);
    for line in [&s.because, &s.todo] {
        if !line.is_empty() {
            println!("  {line}");
        }
    }
    println!(
        "  {:.5} V with every part at its value, ±{:.2e} V (1σ), at worst {:.5} V to {:.5} V, {} runs",
        s.nominal, s.sigma, s.worst[0], s.worst[1], s.runs
    );
    for b in s.blame.iter().filter(|b| b.share >= 0.001).take(10) {
        println!(
            "  {:<8} ±{:<6} {:>5.1} % of the spread{}",
            b.reference,
            format!("{} %", (b.tolerance * 1e5).round() / 1e3),
            b.share * 100.0,
            if r.assumed.contains(&b.reference) {
                "  (tolerance assumed)"
            } else {
                ""
            }
        );
    }
    for f in &s.fixes {
        println!("  → {}: about {:.3} % would fail", f.text, f.fails * 100.0);
    }
    for n in &r.notes {
        println!("  {n}");
    }
}

pub fn print_heat(r: &Value) {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let c = |v: &Value| {
        v.as_f64()
            .map_or("    ?".to_string(), |c| format!("{c:5.0}"))
    };
    println!("{}", text(&r["headline"]));
    for key in ["because", "todo"] {
        if !text(&r[key]).is_empty() {
            println!("  {}", text(&r[key]));
        }
    }
    let list = |key: &str| r[key].as_array().cloned().unwrap_or_default();
    if !list("parts").is_empty() {
        println!("  {:<10} {:>8}  board °C  inside °C", "part", "W");
    }
    for p in list("parts").iter().take(10) {
        println!(
            "  {:<10} {:8.3}     {}      {}",
            text(&p["part"]),
            p["watts"].as_f64().unwrap_or_default(),
            c(&p["board_c"]),
            c(&p["inside_c"])
        );
    }
    for t in list("tracks").iter().take(3) {
        println!(
            "  track of {} on {}, {} mm: {:.2} A, {} °C",
            text(&t["net"]),
            text(&t["layer"]),
            t["width"],
            t["amps"].as_f64().unwrap_or_default(),
            c(&t["c"]).trim()
        );
    }
    let time = &r["over_time"];
    if time.is_object() {
        println!("  over time: {}", text(&time["headline"]));
        println!("    {}", text(&time["because"]));
    }
    for f in list("fixes") {
        println!("  → {}: {} °C", text(&f["do"]), c(&f["hottest_c"]).trim());
    }
}
