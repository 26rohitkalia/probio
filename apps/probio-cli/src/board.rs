//! What the copper of a board adds to the circuit on it, on the command line and over MCP.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use probio_kicad::{load_hierarchical_schematic, SchematicDocument};
use probio_sim::checks::BoardFlows;
use probio_sim::copper::cooling::{BoardHeat, Surroundings};
use probio_sim::copper::crosstalk::{CrosstalkQuestion, CrosstalkReport};
use probio_sim::copper::emission::{
    EmissionQuestion, EmissionReport, EmissionStudy, GivenSignal, Standard,
};
use probio_sim::copper::impedance::{
    choices, judge, ImpedanceQuestion, ImpedanceReport, NetChoice,
};
use probio_sim::copper::pairs::{PairKind, PairQuestion, PairReport};
use probio_sim::copper::supply::{loads, Need, SupplyCopper};
use probio_sim::copper::switching::{improve, inspect, rail_volts, stages, Given};
use probio_sim::copper::wiring::{Effort, NetReport, Wiring, WiringReport};
use probio_sim::magnetics::{loaded_inductors, CoreReport, Question, Winding};
use probio_sim::yield_bench::{Measure, YieldQuestion, YieldReport};
use probio_sim::{
    discover_environment, Bench, BoardCopper, DeckOptions, SanitizePolicy, VirtualBenchElement,
    WarmWorkerPool,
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
        println!("not routed yet, taken as ideal: {net}");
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
                    "ringing": f.ringing, "verdict": f.verdict,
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
    let (mut supplies, mut others) = (Vec::new(), Vec::new());
    for load in &found {
        let volts = ask.volts.or(load.volts);
        let why = if volts.is_none() {
            Some("its voltage is not known: give it as volts")
        } else if supplies.len() >= ask.most {
            Some("not solved yet: ask for it by part and net")
        } else {
            None
        };
        let (Some(volts), None) = (volts, why) else {
            others.push(json!({ "part": load.part, "net": load.net, "why": why }));
            continue;
        };
        let need = Need::asked(volts, ask.share, ask.amps, ask.up_to_hz)?;
        let solved = SupplyCopper::new(doc, copper, load, Some(volts), &mut |_| true)
            .ok_or("the supply could not be solved")?;
        let r = solved.judge(need);
        let fixes: Vec<Value> = copper
            .filter(|_| ask.fixes)
            .and_then(|c| solved.improve(c, need, &mut |_| true))
            .unwrap_or_default()
            .iter()
            .map(|f| {
                json!({
                    "do": f.text, "farads": f.farads, "verdict": f.verdict,
                    "highest": f.weakest, "pads_mm": f.outline,
                })
            })
            .collect();
        supplies.push(json!({
            "part": r.part, "net": r.net, "volts": volts, "verdict": r.verdict,
            "headline": r.headline, "because": r.because, "todo": r.todo,
            "target_ohm": r.target_ohm, "band_hz": r.band_hz, "highest": r.weakest,
            "holds_to_hz": r.holds_to_hz, "capacitors": r.capacitors,
            "unrouted": r.unrouted, "source": r.source, "plane_pf": r.plane_pf,
            "chip_at_mm": r.middle, "fixes": fixes,
        }));
    }
    Ok(json!({
        "supplies": supplies,
        "others": others,
        "assumed": {
            "ripple": ask.share, "step_a": ask.amps,
            "source": "20 mΩ and 100 nH for the part that feeds a supply",
            "capacitors": "what is left at voltage from value, case and rating, for several makers",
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

/// How warm the board and its parts get with what a run of `stop` seconds sends through them, and
/// with `fixes`, what would cool the hottest.
pub fn heat(
    sch: &Path,
    doc: &SchematicDocument,
    [air_c, limit_c]: [Option<f64>; 2],
    watts: BTreeMap<String, f64>,
    stop: &str,
    fixes: bool,
) -> Result<Value, String> {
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
        .map(|f| json!({ "do": f.text, "hottest_c": f.c, "verdict": f.verdict }))
        .collect();
    Ok(json!({
        "verdict": r.verdict, "headline": r.headline, "because": r.because, "todo": r.todo,
        "watts": r.watts, "copper_watts": r.copper_watts, "parts": r.parts, "tracks": r.tracks,
        "heat_not_known": r.unknown, "fixes": fixes, "simulation_failed": not_run,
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

/// Judge an inductor by its current in a simulation.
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
        println!("  The smallest cores that do:");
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
        .ok_or_else(|| format!("`{text}` is no tolerance: write it as R1=0.1"))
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
        format!("{name} is no kind of pair. Known: usb-high, usb-full, ethernet-1000, ethernet-100, can, lvds")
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
    let report = judge(&doc, &copper, &question)?;
    Ok((report, choices(&doc, &copper)))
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
        .map_err(|_| format!("`{name}` is none of cispr-b, cispr-a, fcc-b and fcc-a"))
}

/// `SCK=8M,3.3,2n` as a net, how often, how much and how fast.
pub fn signal(text: &str) -> Result<(String, GivenSignal), String> {
    let wrong = || format!("`{text}` is no signal: write it as SCK=8M,3.3,2n");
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
        println!("  Not known how fast: {}", r.unknown.join(", "));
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
    for f in list("fixes") {
        println!("  → {}: {} °C", text(&f["do"]), c(&f["hottest_c"]).trim());
    }
}
