//! Headless CLI & Hardware CI Gate (`probio doctor`, `check`, `run`, `verify`, `export-html`).
//! 100% project-agnostic: zero hardcoded stop times, frequencies, or silent trace fallbacks.

mod mcp;

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use probio_core::dsp::{analyze_bode_stability, measure_waveform};
use probio_core::signal::{PlotData, TraceValues};
use probio_core::value::{format_engineering, parse_engineering_value};
use probio_core::Unit;
use probio_kicad::{
    audit_component_parameters, load_hierarchical_schematic, ChipLoad, ParameterSeverity,
    ProbioConfig, SchematicDocument, SpecAssertion,
};
use probio_sim::{
    audit_soa_stress, build_spice_deck, check_board, check_spec, discover_environment, explain_net,
    extract_real_component_vi, required_analysis, stress_reports, suggest_tran_step, AcSweepKind,
    AnalysisConfig, Basis, BoardCopper, BoardReport, CheckInput, DeckOptions, LimitedBy, ModelNote,
    Rail, SanitizePolicy, Supply, VerdictLevel, VirtualBenchElement, WarmWorkerClient, Why,
};

#[derive(Debug, Parser)]
#[command(
    name = "probio",
    version,
    about = "Open-source KiCad-native SPICE simulation workbench & Hardware CI gate"
)]
struct Cli {
    #[command(subcommand)]
    command: SubCmd,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, ValueEnum)]
enum CliAnalysis {
    Op,
    Tran,
    Ac,
}

impl CliAnalysis {
    /// The analysis a spec is checked in: its own if it names one, otherwise the chosen default.
    fn for_spec(spec: &SpecAssertion, default: Self) -> Result<Self, String> {
        Ok(match required_analysis(spec)? {
            Some("op") => Self::Op,
            Some("tran") => Self::Tran,
            Some("ac") => Self::Ac,
            _ => default,
        })
    }
}

#[derive(Debug, Subcommand)]
enum SubCmd {
    /// Inspect local libngspice, XSPICE codemodels, kicad-cli, and worker binary.
    Doctor {
        #[arg(long)]
        json: bool,
    },
    /// Audit KiCad schematic parameters against the 16-class simulation readiness schema.
    Check {
        /// Path to `.kicad_pro`, `.kicad_sch`, or project directory
        project: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Simulate a board and check it: problems, risks, how each is known, and what to do.
    /// Fails if there is a problem.
    Review {
        /// Path to `.kicad_pro`, `.kicad_sch`, or project directory
        project: PathBuf,
        #[arg(long, value_enum, default_value_t = CliAnalysis::Tran)]
        analysis: CliAnalysis,
        /// Transient stop time (e.g., `2m`, `500u`)
        #[arg(long, default_value = "2m")]
        stop: String,
        #[arg(long)]
        json: bool,
    },
    /// Say why a net is at the voltage it is, part by part back to where it comes from.
    Why {
        /// Path to `.kicad_pro`, `.kicad_sch`, or project directory
        project: PathBuf,
        /// Name of the net, such as `+3V3`
        net: String,
        /// Transient stop time (e.g., `2m`, `500u`)
        #[arg(long, default_value = "2m")]
        stop: String,
        #[arg(long)]
        json: bool,
    },
    /// Run a simulation on a KiCad project via the isolated `probio-sim-worker`.
    Run {
        /// Path to `.kicad_pro`, `.kicad_sch`, or project directory
        project: PathBuf,
        #[arg(long, value_enum, default_value_t = CliAnalysis::Tran)]
        analysis: CliAnalysis,
        /// Transient stop time (e.g., `2m`, `500u`, `50n`, `100m`)
        #[arg(long, default_value = "2m")]
        stop: String,
        /// Transient start saving time (e.g., `0`, `1m`)
        #[arg(long, default_value = "0")]
        start: String,
        /// Optional transient max timestep (e.g., `1u`)
        #[arg(long)]
        max_step: Option<String>,
        /// Use Initial Conditions (`.tran ... uic`)
        #[arg(long)]
        uic: bool,
        /// AC sweep start frequency (e.g., `10`, `100`)
        #[arg(long, default_value = "10")]
        f_start: String,
        /// AC sweep stop frequency (e.g., `1Meg`, `100Meg`)
        #[arg(long, default_value = "1Meg")]
        f_stop: String,
        /// AC points per decade
        #[arg(long, default_value_t = 35)]
        points: usize,
        /// Optional explicit AC excitation source RefDes (e.g., `V_IN`)
        #[arg(long)]
        ac_source: Option<String>,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        csv: bool,
    },
    /// Execute declarative `probio.toml` spec verification with strict deterministic CI exit codes.
    Verify {
        /// Path to `.kicad_pro`, `.kicad_sch`, or project directory
        project: PathBuf,
        /// Optional path to `probio.toml` (defaults to sibling `probio.toml`)
        #[arg(long)]
        spec: Option<PathBuf>,
        /// Analysis (`op`, `tran`, `ac`) for specs that do not name one with `analysis = "..."`
        #[arg(long, value_enum, default_value_t = CliAnalysis::Tran)]
        analysis: CliAnalysis,
        /// Transient stop time (e.g., `2m`, `50m`)
        #[arg(long, default_value = "2m")]
        stop: String,
        /// Transient start time
        #[arg(long, default_value = "0")]
        start: String,
        /// Optional transient max timestep
        #[arg(long)]
        max_step: Option<String>,
        /// Use Initial Conditions (`.tran ... uic`)
        #[arg(long)]
        uic: bool,
        /// AC sweep start frequency
        #[arg(long, default_value = "10")]
        f_start: String,
        /// AC sweep stop frequency
        #[arg(long, default_value = "1Meg")]
        f_stop: String,
        /// AC points per decade
        #[arg(long, default_value_t = 35)]
        points: usize,
        /// Optional explicit AC excitation source RefDes
        #[arg(long)]
        ac_source: Option<String>,
        /// Optional path to write a Git PR Markdown regression report
        #[arg(long)]
        markdown: Option<PathBuf>,
        /// Fail if any part is approximated or left out, not only if a spec fails
        #[arg(long)]
        require_models: bool,
    },
    /// Simulate and export a self-contained offline HTML Design Review Bundle (waveforms, SOA, lint, BOM).
    ExportHtml {
        project: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, value_enum, default_value_t = CliAnalysis::Tran)]
        analysis: CliAnalysis,
        #[arg(long, default_value = "2m")]
        stop: String,
    },
    /// Run a local, offline-first Model Context Protocol (MCP) JSON-RPC stdio server (`FR-DSP-09`).
    Mcp {
        /// Authorized workspace root directory (defaults to current working directory).
        #[arg(long)]
        workspace: Option<PathBuf>,
    },
}

struct AnalysisFlags<'a> {
    kind: CliAnalysis,
    stop: &'a str,
    start: &'a str,
    max_step: Option<&'a str>,
    uic: bool,
    f_start: &'a str,
    f_stop: &'a str,
    points: usize,
}

pub(crate) fn resolve_sch_path(input: &Path) -> Result<PathBuf, String> {
    if input.is_dir() {
        let mut pro_files = Vec::new();
        let mut sch_files = Vec::new();
        if let Ok(entries) = fs::read_dir(input) {
            for e in entries.flatten() {
                let p = e.path();
                if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
                    if ext.eq_ignore_ascii_case("kicad_pro") {
                        pro_files.push(p);
                    } else if ext.eq_ignore_ascii_case("kicad_sch") {
                        sch_files.push(p);
                    }
                }
            }
        }
        if let Some(pro) = pro_files.first() {
            let sibling = pro.with_extension("kicad_sch");
            if sibling.is_file() {
                return Ok(sibling);
            }
        }
        if sch_files.len() == 1 {
            return Ok(sch_files.remove(0));
        }
        return Err(format!(
            "directory `{}` does not contain a unique root `.kicad_sch` (found {})",
            input.display(),
            sch_files.len()
        ));
    }
    if input
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("kicad_pro"))
    {
        let sch = input.with_extension("kicad_sch");
        if sch.is_file() {
            return Ok(sch);
        }
        return Err(format!(
            "sibling schematic `{}` not found next to `{}`",
            sch.display(),
            input.display()
        ));
    }
    if input.is_file() {
        Ok(input.to_path_buf())
    } else {
        Err(format!("project file `{}` does not exist", input.display()))
    }
}

fn build_analysis(flags: &AnalysisFlags<'_>) -> Result<AnalysisConfig, String> {
    match flags.kind {
        CliAnalysis::Op => Ok(AnalysisConfig::OperatingPoint),
        CliAnalysis::Tran => {
            let stop_s = parse_engineering_value(flags.stop)
                .map_err(|e| format!("invalid --stop `{}`: {e}", flags.stop))?
                .value;
            let start_s = parse_engineering_value(flags.start)
                .map_err(|e| format!("invalid --start `{}`: {e}", flags.start))?
                .value;
            let max_step_s = match flags.max_step {
                Some(ms) => Some(
                    parse_engineering_value(ms)
                        .map_err(|e| format!("invalid --max-step `{ms}`: {e}"))?
                        .value,
                ),
                None => None,
            };
            Ok(AnalysisConfig::Transient {
                step_s: suggest_tran_step(stop_s, None),
                stop_s,
                start_s,
                max_step_s,
                uic: flags.uic,
            })
        }
        CliAnalysis::Ac => {
            let f_start_hz = parse_engineering_value(flags.f_start)
                .map_err(|e| format!("invalid --f-start `{}`: {e}", flags.f_start))?
                .value;
            let f_stop_hz = parse_engineering_value(flags.f_stop)
                .map_err(|e| format!("invalid --f-stop `{}`: {e}", flags.f_stop))?
                .value;
            Ok(AnalysisConfig::AcSmallSignal {
                sweep: AcSweepKind::Decade,
                points: flags.points.max(5),
                f_start_hz,
                f_stop_hz,
            })
        }
    }
}

struct SimRun {
    rails: Vec<Rail>,
    loads: Vec<ChipLoad>,
    plot: PlotData,
    ammeters: HashMap<String, String>,
    elapsed_ms: f64,
    model_notes: Vec<ModelNote>,
    checks: BoardReport,
}

/// One line per distinct reason: `Q201, Q203: simulated as a generic PNP transistor`.
fn describe_notes(notes: &[ModelNote]) -> Vec<String> {
    let mut groups: Vec<(bool, &str, Vec<&str>)> = Vec::new();
    for n in notes {
        match groups
            .iter_mut()
            .find(|(out, reason, _)| *out == n.left_out && *reason == n.reason)
        {
            Some((_, _, refs)) => refs.push(&n.reference),
            None => groups.push((n.left_out, &n.reason, vec![&n.reference])),
        }
    }
    groups.sort_by_key(|(left_out, _, _)| !left_out);
    groups
        .into_iter()
        .map(|(left_out, reason, refs)| {
            let what = if left_out { "left out, " } else { "" };
            format!("{}: {what}{reason}", refs.join(", "))
        })
        .collect()
}

/// How a finding is known, in a word.
const fn basis_word(basis: Basis) -> &'static str {
    match basis {
        Basis::Simulated => "simulated",
        Basis::Calculated => "calculated",
        Basis::Assumed => "assumed",
    }
}

fn severity_word(severity: &str) -> &'static str {
    match severity {
        "ERROR" => "Problem",
        "WARN" => "Risk",
        _ => "Note",
    }
}

/// The supplies as a tree, a line for each.
fn print_power(supplies: &[Supply]) {
    if supplies.is_empty() {
        return;
    }
    println!("\nPower:");
    let depth = |i: usize| std::iter::successors(Some(i), |&k| supplies.get(k)?.parent).count();
    // Each supply right under the one it is made from.
    let mut todo: Vec<usize> = (0..supplies.len())
        .rev()
        .filter(|&i| supplies[i].parent.is_none())
        .collect();
    while let Some(i) = todo.pop() {
        let s = &supplies[i];
        let mut line = format!(
            "{}{}  {}, {}",
            "  ".repeat(depth(i)),
            if s.named { &s.net } else { "(no name)" },
            format_engineering(s.volts, Unit::Volt),
            format_engineering(s.amps, Unit::Ampere)
        );
        if let Some(part) = &s.part {
            let _ = write!(line, "  through {part}");
        }
        if let Some((most, by)) = s.limit {
            let _ = write!(
                line,
                ", which can give {}{}",
                format_engineering(most, Unit::Ampere),
                if by == LimitedBy::Heat {
                    " before it gets too hot"
                } else {
                    ""
                }
            );
        }
        if !s.unknown.is_empty() {
            let _ = write!(line, "  (not counting {})", s.unknown.join(", "));
        }
        println!("{line}");
        todo.extend(
            (0..supplies.len())
                .rev()
                .filter(|&k| supplies[k].parent == Some(i)),
        );
    }
}

fn print_why(why: &Why) {
    for (i, step) in why.steps.iter().enumerate() {
        println!(
            "{}{}  {}",
            if i == 0 { "" } else { "← " },
            step.net,
            format_engineering(step.volts, Unit::Volt)
        );
        if let (0, Some((low, high))) = (i, why.moves) {
            println!(
                "  It moves between {} and {}. This is about its average.",
                format_engineering(low, Unit::Volt),
                format_engineering(high, Unit::Volt)
            );
        }
        println!("  {}", step.text);
    }
}

fn print_checks(checks: &BoardReport) {
    println!("{}", checks.verdict.headline);
    if !checks.verdict.detail.is_empty() {
        println!("{}", checks.verdict.detail);
    }
    for f in &checks.findings {
        println!(
            "\n{} · {} · {}  ({})",
            severity_word(&f.severity),
            f.reference,
            f.headline,
            basis_word(f.basis)
        );
        println!("  {}", f.explanation);
        if !f.fix.is_empty() {
            println!("  {}", f.fix);
        }
    }
    print_power(&checks.power);
    println!("\nChecked:");
    for c in &checks.coverage {
        println!("  {:>4}  {}", c.checked, c.title);
        for skipped in &c.skipped {
            println!("        not checked: {skipped}");
        }
    }
}

fn checks_as_html(checks: &BoardReport) -> String {
    let mut out = format!(
        "<h2>{}</h2><p>{}</p>",
        escape_html(&checks.verdict.headline),
        escape_html(&checks.verdict.detail)
    );
    if !checks.findings.is_empty() {
        out.push_str("<table><thead><tr><th></th><th>Part</th><th>Finding</th><th>What to do</th><th>Known from</th></tr></thead><tbody>");
        for f in &checks.findings {
            let _ = writeln!(
                out,
                "<tr><td>{}</td><td>{}</td><td><strong>{}</strong><br>{}</td><td>{}</td><td>{}</td></tr>",
                severity_word(&f.severity),
                escape_html(&f.reference),
                escape_html(&f.headline),
                escape_html(&f.explanation),
                escape_html(&f.fix),
                basis_word(f.basis),
            );
        }
        out.push_str("</tbody></table>");
    }
    let skipped: Vec<&String> = checks.coverage.iter().flat_map(|c| &c.skipped).collect();
    if !skipped.is_empty() {
        out.push_str("<p>Not checked:</p><ul>");
        for s in skipped {
            let _ = writeln!(out, "<li>{}</li>", escape_html(s));
        }
        out.push_str("</ul>");
    }
    out
}

/// Goes to stderr, so `--json` and `--csv` output stays clean.
fn warn_about_models(notes: &[ModelNote]) {
    if notes.is_empty() {
        return;
    }
    eprintln!("warning: some parts are not simulated as themselves:");
    for line in describe_notes(notes) {
        eprintln!("  {line}");
    }
}

/// What the project says its chips draw, and its board.
fn board_facts(sch_path: &Path) -> Result<(Vec<ChipLoad>, Option<BoardCopper>), String> {
    let config = sch_path.with_file_name("probio.toml");
    let loads = if config.is_file() {
        ProbioConfig::load(&config)
            .map_err(|e| format!("{} can't be read: {e}", config.display()))?
            .loads
    } else {
        Vec::new()
    };
    let copper = match BoardCopper::file_beside(sch_path) {
        Some(file) => match BoardCopper::open(&file) {
            Ok(copper) => Some(copper),
            Err(e) => {
                eprintln!("warning: {} can't be read: {e}", file.display());
                None
            }
        },
        None => None,
    };
    Ok((loads, copper))
}

fn run_sim_for_doc(
    sch_path: &Path,
    doc: &SchematicDocument,
    analysis: &AnalysisConfig,
    ac_source: Option<String>,
) -> Result<SimRun, String> {
    let env = discover_environment();
    let worker_bin = env
        .worker_bin_path
        .ok_or_else(|| "probio-sim-worker binary not found (run `probio doctor`)".to_string())?;
    let project_dir = sch_path.parent().map(Path::to_path_buf);
    let allowed_roots = project_dir.iter().cloned().collect::<Vec<_>>();
    let (loads, copper) = board_facts(sch_path)?;
    let opts = DeckOptions {
        inject_ammeters: true,
        virtual_bench: loads
            .iter()
            .cloned()
            .map(VirtualBenchElement::ChipLoad)
            .collect(),
        ac_source_ref: ac_source,
        sanitize_policy: SanitizePolicy {
            allowed_roots: allowed_roots.clone(),
            project_dir: project_dir.clone(),
            allow_osdi: false,
        },
        ..DeckOptions::default()
    };
    let gen =
        build_spice_deck(doc, analysis, &opts).map_err(|e| format!("deck build failed: {e}"))?;

    let mut client = WarmWorkerClient::spawn(worker_bin, env.libngspice_path)
        .map_err(|e| format!("failed to spawn worker: {e}"))?;
    client.set_include_policy(project_dir, allowed_roots);
    let (db, _log, elapsed_ms, _mcu_telemetry) = client
        .run_deck_with_mcus(&gen.spice_deck, &gen.mcu_specs, "cli_run")
        .map_err(|e| format!("simulation failed: {e}"))?;
    let plot = db
        .plots
        .into_iter()
        .next()
        .ok_or_else(|| "simulation returned no plots".to_string())?;
    let stress = stress_reports(doc, &plot, &gen.ammeter_branches);
    let checks = check_board(&CheckInput {
        doc,
        edits: &opts.value_overrides,
        plot: Some(&plot),
        ammeter_branches: &gen.ammeter_branches,
        model_notes: &gen.model_notes,
        rails: &gen.rails,
        stress: &stress,
        mcu_specs: &gen.mcu_specs,
        loads: &loads,
        copper: copper.as_ref(),
    });
    Ok(SimRun {
        rails: gen.rails,
        loads,
        checks,
        plot,
        ammeters: gen.ammeter_branches,
        elapsed_ms,
        model_notes: gen.model_notes,
    })
}

fn escape_html(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn render_svg_waveforms(plot: &PlotData) -> String {
    let palette = ["#00E676", "#38BDF8", "#F59E0B", "#A78BFA", "#FB7185"];
    let traces: Vec<_> = plot
        .traces
        .iter()
        .filter(|t| {
            !t.name.starts_with("am_")
                && !t.name.starts_with("int_")
                && !t.name.ends_with("#branch")
        })
        .take(5)
        .collect();
    if traces.is_empty() || plot.x.len() < 2 {
        return "<p style='color:#7A8B82'>Single-point operating point (no time/frequency sweep SVG).</p>"
            .to_string();
    }
    let w = 860.0_f64;
    let h = 240.0_f64;
    let pad_l = 52.0_f64;
    let pad_r = 18.0_f64;
    let pad_t = 18.0_f64;
    let pad_b = 26.0_f64;
    let pw = w - pad_l - pad_r;
    let ph = h - pad_t - pad_b;

    let xs: Vec<f64> = if plot.is_complex {
        plot.x.iter().map(|v| v.max(1e-12).log10()).collect()
    } else {
        plot.x.clone()
    };
    let x_min = xs.iter().copied().fold(f64::INFINITY, f64::min);
    let x_max = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let x_span = (x_max - x_min).max(1e-15);

    let y_series: Vec<Vec<f64>> = traces
        .iter()
        .map(|tr| {
            if plot.is_complex {
                tr.values.magnitude_db()
            } else {
                tr.values.magnitude()
            }
        })
        .collect();
    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    for ys in &y_series {
        for &v in ys {
            if v.is_finite() {
                y_min = y_min.min(v);
                y_max = y_max.max(v);
            }
        }
    }
    if !y_min.is_finite() || (y_max - y_min).abs() < 1e-9 {
        y_min = 0.0;
        y_max = 1.0;
    }
    let y_span = (y_max - y_min).max(1e-12);

    let mut svg = format!(
        "<svg viewBox='0 0 {w} {h}' style='width:100%;max-width:920px;background:#0D110F;border:1px solid #1E2823;border-radius:8px;display:block'>\n"
    );
    for i in 0..=4 {
        let py = pad_t + (f64::from(i) / 4.0) * ph;
        let _ = writeln!(
            svg,
            "  <line x1='{pad_l}' y1='{py:.1}' x2='{:.1}' y2='{py:.1}' stroke='#18211C' stroke-width='1'/>",
            pad_l + pw
        );
    }
    let step = (xs.len() / 240).max(1);
    for (ti, ys) in y_series.iter().enumerate() {
        let col = palette[ti % palette.len()];
        let mut pts = String::new();
        for i in (0..xs.len().min(ys.len())).step_by(step) {
            let px = pad_l + ((xs[i] - x_min) / x_span) * pw;
            let py = pad_t + ph - ((ys[i] - y_min) / y_span) * ph;
            let _ = write!(pts, "{px:.1},{py:.1} ");
        }
        let _ = writeln!(
            svg,
            "  <polyline fill='none' stroke='{col}' stroke-width='1.8' points='{pts}'/>"
        );
    }
    let y_unit = if plot.is_complex { "dB" } else { "V" };
    let _ = writeln!(
        svg,
        "  <text x='6' y='{:.1}' fill='#7A8B82' font-size='10' font-family='monospace'>{y_max:.2} {y_unit}</text>",
        pad_t + 9.0
    );
    let _ = writeln!(
        svg,
        "  <text x='6' y='{:.1}' fill='#7A8B82' font-size='10' font-family='monospace'>{y_min:.2} {y_unit}</text>",
        pad_t + ph
    );
    svg.push_str("</svg>\n<div style='display:flex;gap:14px;flex-wrap:wrap;margin-top:8px;font-family:monospace;font-size:12px'>");
    for (ti, tr) in traces.iter().enumerate() {
        let col = palette[ti % palette.len()];
        let _ = write!(
            svg,
            "<span style='color:{col}'>● {}</span>",
            escape_html(&tr.name)
        );
    }
    svg.push_str("</div>");
    svg
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    match cli.command {
        SubCmd::Doctor { json } => {
            let report = discover_environment();
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
                );
            } else {
                println!("Probio Toolchain Doctor (v{})", env!("CARGO_PKG_VERSION"));
                println!(
                    "  libngspice:      {}",
                    report
                        .libngspice_path
                        .as_deref()
                        .map_or_else(|| "MISSING".to_string(), |p| p.display().to_string())
                );
                println!(
                    "  XSPICE models:   {}",
                    report
                        .xspice_codemodels_dir
                        .as_deref()
                        .map_or_else(|| "not found".to_string(), |p| p.display().to_string())
                );
                println!(
                    "  kicad-cli:       {}",
                    report.kicad_cli_path.as_deref().map_or_else(
                        || "not found (using native parser)".to_string(),
                        |p| p.display().to_string()
                    )
                );
                println!(
                    "  sim-worker:      {}",
                    report
                        .worker_bin_path
                        .as_deref()
                        .map_or_else(|| "MISSING".to_string(), |p| p.display().to_string())
                );
                if let Some(note) = report.degraded_mode_note {
                    println!("  Note: {note}");
                }
            }
            ExitCode::SUCCESS
        }

        SubCmd::Check { project, json } => {
            let sch = match resolve_sch_path(&project) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            let doc = match load_hierarchical_schematic(&sch) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("error loading schematic: {e}");
                    return ExitCode::from(2);
                }
            };
            let issues = audit_component_parameters(&doc.components);
            let blocking = issues
                .iter()
                .filter(|i| i.severity == ParameterSeverity::RequiredBeforeRun)
                .count();
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&issues).unwrap_or_else(|_| "[]".to_string())
                );
            } else {
                println!(
                    "Checked {} ({} components, {} nets): {} issue(s), {} blocking",
                    sch.display(),
                    doc.components.len(),
                    doc.nets.len(),
                    issues.len(),
                    blocking
                );
                for iss in &issues {
                    let sev = match iss.severity {
                        ParameterSeverity::RequiredBeforeRun => "ERROR",
                        ParameterSeverity::RequiredForMcSoa => "WARN ",
                        ParameterSeverity::OptionalParasitic => "INFO ",
                    };
                    println!("  [{sev}] {}: {}", iss.reference, iss.message);
                }
            }
            if blocking > 0 {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }

        SubCmd::Review {
            project,
            analysis,
            stop,
            json,
        } => {
            let run = resolve_sch_path(&project).and_then(|sch| {
                let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
                let cfg = build_analysis(&AnalysisFlags {
                    kind: analysis,
                    stop: &stop,
                    start: "0",
                    max_step: None,
                    uic: false,
                    f_start: "10",
                    f_stop: "1Meg",
                    points: 35,
                })?;
                run_sim_for_doc(&sch, &doc, &cfg, None)
            });
            let run = match run {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&run.checks).unwrap_or_else(|_| "{}".to_string())
                );
            } else {
                print_checks(&run.checks);
                warn_about_models(&run.model_notes);
            }
            if run.checks.verdict.level == VerdictLevel::Problem {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }

        SubCmd::Why {
            project,
            net,
            stop,
            json,
        } => {
            let answer = resolve_sch_path(&project).and_then(|sch| {
                let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
                let cfg = build_analysis(&AnalysisFlags {
                    kind: CliAnalysis::Tran,
                    stop: &stop,
                    start: "0",
                    max_step: None,
                    uic: false,
                    f_start: "10",
                    f_stop: "1Meg",
                    points: 35,
                })?;
                let run = run_sim_for_doc(&sch, &doc, &cfg, None)?;
                explain_net(
                    &CheckInput {
                        doc: &doc,
                        edits: &HashMap::new(),
                        plot: Some(&run.plot),
                        ammeter_branches: &run.ammeters,
                        model_notes: &run.model_notes,
                        rails: &run.rails,
                        stress: &[],
                        mcu_specs: &[],
                        loads: &run.loads,
                        copper: None,
                    },
                    &net,
                )
            });
            match answer {
                Ok(why) if json => println!(
                    "{}",
                    serde_json::to_string_pretty(&why).unwrap_or_else(|_| "{}".to_string())
                ),
                Ok(why) => print_why(&why),
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            }
            ExitCode::SUCCESS
        }

        SubCmd::Run {
            project,
            analysis,
            stop,
            start,
            max_step,
            uic,
            f_start,
            f_stop,
            points,
            ac_source,
            json,
            csv,
        } => {
            let sch = match resolve_sch_path(&project) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            let doc = match load_hierarchical_schematic(&sch) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("error loading schematic: {e}");
                    return ExitCode::from(2);
                }
            };
            let cfg = match build_analysis(&AnalysisFlags {
                kind: analysis,
                stop: &stop,
                start: &start,
                max_step: max_step.as_deref(),
                uic,
                f_start: &f_start,
                f_stop: &f_stop,
                points,
            }) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            let run = match run_sim_for_doc(&sch, &doc, &cfg, ac_source) {
                Ok(res) => res,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(1);
                }
            };
            warn_about_models(&run.model_notes);
            let SimRun {
                plot, elapsed_ms, ..
            } = run;

            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&plot).unwrap_or_else(|_| "{}".to_string())
                );
            } else if csv {
                print!("{}", plot.x_name);
                for tr in &plot.traces {
                    if tr.name.starts_with("am_") || tr.name.starts_with("int_") {
                        continue;
                    }
                    if matches!(tr.values, TraceValues::Complex(_)) {
                        print!(",{}_db,{}_deg", tr.name, tr.name);
                    } else {
                        print!(",{}", tr.name);
                    }
                }
                println!();
                let cols: Vec<(bool, Vec<f64>, Option<Vec<f64>>)> = plot
                    .traces
                    .iter()
                    .filter(|t| !t.name.starts_with("am_") && !t.name.starts_with("int_"))
                    .map(|t| {
                        if matches!(t.values, TraceValues::Complex(_)) {
                            (
                                true,
                                t.values.magnitude_db(),
                                Some(t.values.phase_deg_unwrapped()),
                            )
                        } else {
                            (false, t.values.magnitude(), None)
                        }
                    })
                    .collect();
                for (row, &xv) in plot.x.iter().enumerate() {
                    print!("{xv:e}");
                    for (is_cx, v1, v2) in &cols {
                        if *is_cx {
                            print!(
                                ",{:e},{:e}",
                                v1.get(row).copied().unwrap_or(0.0),
                                v2.as_ref().and_then(|p| p.get(row).copied()).unwrap_or(0.0)
                            );
                        } else {
                            print!(",{:e}", v1.get(row).copied().unwrap_or(0.0));
                        }
                    }
                    println!();
                }
            } else {
                println!(
                    "Simulated {} in {elapsed_ms:.1} ms ({} points, {} traces):",
                    sch.display(),
                    plot.x.len(),
                    plot.traces.len()
                );
                for tr in &plot.traces {
                    if tr.name.starts_with("am_") || tr.name.starts_with("int_") {
                        continue;
                    }
                    if plot.is_complex {
                        let mag = tr.values.magnitude_db();
                        let ph = tr.values.phase_deg_unwrapped();
                        let stab = analyze_bode_stability(&plot.x, &mag, &ph);
                        let peak = mag.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                        println!(
                            "  {:<18} peak={:<9.2} dB  -3dB={}",
                            tr.name,
                            peak,
                            stab.cutoff_minus_3db_hz.map_or_else(
                                || "—".to_string(),
                                |f| format_engineering(f, Unit::Hertz)
                            )
                        );
                    } else if tr.values.len() == 1 {
                        let v = tr.values.magnitude().first().copied().unwrap_or(0.0);
                        println!("  {:<18} dc={}", tr.name, format_engineering(v, tr.unit));
                    } else {
                        let y = tr.values.magnitude();
                        if let Ok(m) = measure_waveform(&plot.x, &y) {
                            println!(
                                "  {:<18} min={:<10} max={:<10} rms={:<10} vpp={}",
                                tr.name,
                                format_engineering(m.min, tr.unit),
                                format_engineering(m.max, tr.unit),
                                format_engineering(m.rms, tr.unit),
                                format_engineering(m.vpp, tr.unit)
                            );
                        }
                    }
                }
            }
            ExitCode::SUCCESS
        }

        SubCmd::Verify {
            project,
            spec,
            analysis,
            stop,
            start,
            max_step,
            uic,
            f_start,
            f_stop,
            points,
            ac_source,
            markdown,
            require_models,
        } => {
            let sch = match resolve_sch_path(&project) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            let explicit_spec = spec.is_some();
            let spec_path = spec.unwrap_or_else(|| {
                sch.parent()
                    .unwrap_or_else(|| Path::new("."))
                    .join("probio.toml")
            });
            if !spec_path.is_file() {
                if explicit_spec {
                    eprintln!(
                        "error: explicit --spec file `{}` does not exist (refusing silent PASS)",
                        spec_path.display()
                    );
                    return ExitCode::from(2);
                }
                eprintln!(
                    "error: no `probio.toml` found at `{}` (pass `--spec <file>` to verify)",
                    spec_path.display()
                );
                return ExitCode::from(2);
            }
            let config = match ProbioConfig::load(&spec_path) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("error parsing `{}`: {e}", spec_path.display());
                    return ExitCode::from(2);
                }
            };
            let doc = match load_hierarchical_schematic(&sch) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            // Each analysis that a spec needs is run once.
            let mut runs: Vec<(CliAnalysis, SimRun)> = Vec::new();
            let mut rows = Vec::with_capacity(config.specs.len());
            for spec in &config.specs {
                let kind = match CliAnalysis::for_spec(spec, analysis) {
                    Ok(k) => k,
                    Err(e) => {
                        eprintln!("error: {e}");
                        return ExitCode::from(2);
                    }
                };
                if !runs.iter().any(|(k, _)| *k == kind) {
                    let cfg = match build_analysis(&AnalysisFlags {
                        kind,
                        stop: &stop,
                        start: &start,
                        max_step: max_step.as_deref(),
                        uic,
                        f_start: &f_start,
                        f_stop: &f_stop,
                        points,
                    }) {
                        Ok(c) => c,
                        Err(e) => {
                            eprintln!("error: {e}");
                            return ExitCode::from(2);
                        }
                    };
                    match run_sim_for_doc(&sch, &doc, &cfg, ac_source.clone()) {
                        Ok(r) => runs.push((kind, r)),
                        Err(e) => {
                            eprintln!("error: {e}");
                            return ExitCode::from(1);
                        }
                    }
                }
                if let Some((_, run)) = runs.iter().find(|(k, _)| *k == kind) {
                    rows.push(check_spec(spec, &run.plot, &run.ammeters));
                }
            }
            let elapsed_ms: f64 = runs.iter().map(|(_, r)| r.elapsed_ms).sum();
            let traces: usize = runs.iter().map(|(_, r)| r.plot.traces.len()).sum();
            // The parts are the same in every analysis, so any run's notes will do.
            let model_notes = runs
                .into_iter()
                .next()
                .map(|(_, r)| r.model_notes)
                .unwrap_or_default();
            let models_ok = !require_models || model_notes.is_empty();
            let all_pass = models_ok && !rows.is_empty() && rows.iter().all(|r| r.pass);

            let mut md = format!(
                "# Probio Hardware Verification Report\n\n- **Schematic:** `{}`\n- **Spec File:** `{}`\n- **Runtime:** `{elapsed_ms:.1} ms` ({} traces)\n\n| Spec | Expression | Measured | Bounds | Status |\n|---|---|---|---|---|\n",
                sch.display(),
                spec_path.display(),
                traces
            );
            for r in &rows {
                let meas_s = r.measured_text();
                let bounds_s = format!(
                    "[{} .. {}]",
                    r.min
                        .map_or_else(|| "-∞".to_string(), |v| format!("{v:.4}")),
                    r.max
                        .map_or_else(|| "+∞".to_string(), |v| format!("{v:.4}"))
                );
                let badge = if r.pass { "PASS" } else { "FAIL" };
                let _ = writeln!(
                    md,
                    "| {} | `{}` | {} | {} | **{}** |",
                    r.name, r.expression, meas_s, bounds_s, badge
                );
            }
            if rows.is_empty() {
                md.push_str("| (No specs defined in probio.toml) | — | — | — | **FAIL** |\n");
            }

            if !model_notes.is_empty() {
                md.push_str("\n## Parts not simulated as themselves\n\n");
                if require_models {
                    md.push_str("**FAIL**: `--require-models` is set.\n\n");
                }
                for line in describe_notes(&model_notes) {
                    let _ = writeln!(md, "- {line}");
                }
            }

            if let Some(md_path) = markdown {
                if let Err(e) = fs::write(&md_path, &md) {
                    eprintln!("error writing markdown report: {e}");
                    return ExitCode::from(2);
                }
            }
            println!("{md}");
            if all_pass {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }

        SubCmd::ExportHtml {
            project,
            out,
            analysis,
            stop,
        } => {
            let sch = match resolve_sch_path(&project) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            let doc = match load_hierarchical_schematic(&sch) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            let cfg = match build_analysis(&AnalysisFlags {
                kind: analysis,
                stop: &stop,
                start: "0",
                max_step: None,
                uic: false,
                f_start: "10",
                f_stop: "1Meg",
                points: 35,
            }) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            let sim_res = run_sim_for_doc(&sch, &doc, &cfg, None);

            let mut sim_section = String::new();
            match sim_res {
                Ok(SimRun {
                    plot,
                    ammeters,
                    elapsed_ms,
                    model_notes,
                    checks,
                    ..
                }) => {
                    warn_about_models(&model_notes);
                    sim_section.push_str(&checks_as_html(&checks));
                    if !model_notes.is_empty() {
                        sim_section.push_str("<h2>Parts Not Simulated as Themselves</h2><ul>");
                        for line in describe_notes(&model_notes) {
                            let _ = writeln!(sim_section, "<li>{}</li>", escape_html(&line));
                        }
                        sim_section.push_str("</ul>");
                    }
                    let svg = render_svg_waveforms(&plot);
                    let _ = writeln!(
                        sim_section,
                        "<h2>Simulated Waveforms ({:.1} ms · {} pts)</h2>\n{svg}",
                        elapsed_ms,
                        plot.x.len()
                    );

                    // Measurements table
                    sim_section.push_str("<h2>Signal Measurements</h2><table><thead><tr><th>Trace</th><th>Min</th><th>Max</th><th>RMS</th><th>Vpp</th></tr></thead><tbody>");
                    for tr in &plot.traces {
                        if tr.name.starts_with("am_") || tr.name.starts_with("int_") {
                            continue;
                        }
                        let ys = tr.values.magnitude();
                        if let Ok(m) = measure_waveform(&plot.x, &ys) {
                            let _ = writeln!(
                                sim_section,
                                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                                escape_html(&tr.name),
                                escape_html(&format_engineering(m.min, tr.unit)),
                                escape_html(&format_engineering(m.max, tr.unit)),
                                escape_html(&format_engineering(m.rms, tr.unit)),
                                escape_html(&format_engineering(m.vpp, tr.unit)),
                            );
                        }
                    }
                    sim_section.push_str("</tbody></table>");

                    // SOA Stress table
                    if !plot.is_complex && plot.x.len() >= 4 {
                        sim_section.push_str("<h2>SOA Stress Audit (Real Kirchhoff Branch Currents)</h2><table><thead><tr><th>RefDes</th><th>Vpeak</th><th>Ipeak</th><th>Ppeak</th><th>Stress</th><th>Status</th></tr></thead><tbody>");
                        for comp in &doc.components {
                            if comp.is_power_symbol() || comp.is_pwr_flag() {
                                continue;
                            }
                            let (v, i) = extract_real_component_vi(&doc, comp, &plot, &ammeters);
                            let rep = audit_soa_stress(comp, &plot.x, &v, &i);
                            let _ = writeln!(
                                sim_section,
                                "<tr><td>{}</td><td>{:.2} V</td><td>{:.2} mA</td><td>{:.1} mW</td><td>{:.1}%</td><td>{}</td></tr>",
                                escape_html(&rep.reference),
                                rep.peak_v,
                                rep.peak_i * 1000.0,
                                rep.peak_p_w * 1000.0,
                                rep.max_stress_pct,
                                escape_html(&rep.status),
                            );
                        }
                        sim_section.push_str("</tbody></table>");
                    }
                }
                Err(e) => {
                    let _ = writeln!(
                        sim_section,
                        "<h2>Simulation Diagnostics</h2><p style='color:#F59E0B'>{}</p>",
                        escape_html(&e)
                    );
                }
            }

            let mut rows_html = String::new();
            for comp in &doc.components {
                if comp.is_power_symbol() || comp.is_pwr_flag() {
                    continue;
                }
                let _ = writeln!(
                    rows_html,
                    "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
                    escape_html(&comp.reference),
                    escape_html(&comp.value),
                    escape_html(&comp.lib_id),
                );
            }
            let html = format!(
                r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<title>Probio Design Review — {title}</title>
<style>
  body {{ background: #070908; color: #F7F4EC; font-family: -apple-system, BlinkMacSystemFont, sans-serif; margin: 2rem; line-height: 1.5; }}
  h1 {{ color: #00E676; margin-bottom: 0.25rem; }}
  h2 {{ color: #2CF296; margin-top: 1.6rem; font-size: 1.05rem; }}
  table {{ border-collapse: collapse; width: 100%; max-width: 920px; margin-top: 0.75rem; }}
  th, td {{ border: 1px solid #1E2823; padding: 8px 12px; text-align: left; font-family: monospace; font-size: 0.85rem; }}
  th {{ background: #121815; color: #2CF296; }}
</style>
</head>
<body>
<h1>Probio Engineering Design Review</h1>
<p>Schematic: <code>{title}</code> · {comp_count} components · {net_count} electrical nets</p>
{sim_section}
<h2>Bill of Materials</h2>
<table><thead><tr><th>RefDes</th><th>Value</th><th>Library Symbol</th></tr></thead>
<tbody>{rows_html}</tbody></table>
</body>
</html>
"#,
                title = escape_html(&sch.display().to_string()),
                comp_count = doc.components.len(),
                net_count = doc.nets.len(),
            );
            if let Err(e) = fs::write(&out, html) {
                eprintln!("error writing `{}`: {e}", out.display());
                return ExitCode::from(2);
            }
            println!(
                "Exported full HTML Design Review Bundle to {}",
                out.display()
            );
            ExitCode::SUCCESS
        }
        SubCmd::Mcp { workspace } => {
            let root = workspace
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            if let Err(e) = mcp::serve_stdio(&root) {
                eprintln!("probio mcp error: {e}");
                return ExitCode::from(2);
            }
            ExitCode::SUCCESS
        }
    }
}
