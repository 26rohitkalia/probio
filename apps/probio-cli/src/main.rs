//! Headless CLI & Hardware CI Gate (`probio doctor`, `check`, `run`, `verify`, `export-html`).

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use probio_app_core::{reduce, AppState, Command};
use probio_core::dsp::measure_waveform;
use probio_core::signal::PlotData;
use probio_core::value::{format_engineering, parse_engineering_value};
use probio_core::Unit;
use probio_kicad::{
    audit_component_parameters, load_hierarchical_schematic, ParameterSeverity, ProbioConfig,
    SchematicDocument,
};
use probio_sim::{
    build_spice_deck, discover_environment, suggest_tran_step, AcSweepKind, AnalysisConfig,
    DeckOptions, WarmWorkerClient,
};
use serde::Serialize;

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

#[derive(Debug, Copy, Clone, ValueEnum)]
enum CliAnalysis {
    Op,
    Tran,
    Ac,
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
        /// Path to `.kicad_pro` or `.kicad_sch`
        project: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Run a simulation on a KiCad project via the isolated `probio-sim-worker`.
    Run {
        /// Path to `.kicad_pro` or `.kicad_sch`
        project: PathBuf,
        #[arg(long, value_enum, default_value_t = CliAnalysis::Tran)]
        analysis: CliAnalysis,
        /// Transient stop time (e.g., `2m`, `500u`)
        #[arg(long, default_value = "2m")]
        stop: String,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        csv: bool,
    },
    /// Execute declarative `probio.toml` spec verification with deterministic CI exit codes.
    Verify {
        /// Path to `.kicad_pro` or `.kicad_sch`
        project: PathBuf,
        /// Optional path to `probio.toml` (defaults to sibling `probio.toml`)
        #[arg(long)]
        spec: Option<PathBuf>,
        /// Optional path to write a Git PR Markdown regression report
        #[arg(long)]
        markdown: Option<PathBuf>,
    },
    /// Export a self-contained offline HTML Design Review Bundle (XSS-escaped).
    ExportHtml {
        project: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
}

#[derive(Debug, Serialize)]
struct SpecEvalRow {
    name: String,
    expression: String,
    measured: Option<f64>,
    min: Option<f64>,
    max: Option<f64>,
    pass: bool,
}

fn resolve_sch_path(input: &Path) -> Result<PathBuf, String> {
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

fn build_analysis(kind: CliAnalysis, stop_str: &str) -> Result<AnalysisConfig, String> {
    match kind {
        CliAnalysis::Op => Ok(AnalysisConfig::OperatingPoint),
        CliAnalysis::Tran => {
            let stop_s = parse_engineering_value(stop_str)
                .map_err(|e| format!("invalid --stop `{stop_str}`: {e}"))?
                .value;
            Ok(AnalysisConfig::Transient {
                step_s: suggest_tran_step(stop_s, None),
                stop_s,
                start_s: 0.0,
                max_step_s: None,
                uic: false,
            })
        }
        CliAnalysis::Ac => Ok(AnalysisConfig::AcSmallSignal {
            sweep: AcSweepKind::Decade,
            points: 20,
            f_start_hz: 10.0,
            f_stop_hz: 1e6,
        }),
    }
}

fn run_sim_for_doc(
    doc: &SchematicDocument,
    analysis: &AnalysisConfig,
) -> Result<(PlotData, f64), String> {
    let env = discover_environment();
    let worker_bin = env
        .worker_bin_path
        .ok_or_else(|| "probio-sim-worker binary not found (run `probio doctor`)".to_string())?;
    let gen = build_spice_deck(doc, analysis, &DeckOptions::default())
        .map_err(|e| format!("deck build failed: {e}"))?;

    let mut client = WarmWorkerClient::spawn(worker_bin, env.libngspice_path)
        .map_err(|e| format!("failed to spawn worker: {e}"))?;
    let (db, _log, elapsed_ms) = client
        .run_deck(&gen.spice_deck, "cli_run")
        .map_err(|e| format!("simulation failed: {e}"))?;
    let plot = db
        .plots
        .into_iter()
        .next()
        .ok_or_else(|| "simulation returned no plots".to_string())?;
    Ok((plot, elapsed_ms))
}

fn evaluate_spec_expression(plot: &PlotData, expr: &str) -> Option<f64> {
    let trimmed = expr.trim();
    let lower = trimmed.to_ascii_lowercase();
    let (metric, inner) =
        if let Some(rest) = lower.strip_prefix("vpp(").and_then(|s| s.strip_suffix(')')) {
            ("vpp", rest)
        } else if let Some(rest) = lower
            .strip_prefix("vrms(")
            .and_then(|s| s.strip_suffix(')'))
        {
            ("vrms", rest)
        } else if let Some(rest) = lower
            .strip_prefix("vmax(")
            .and_then(|s| s.strip_suffix(')'))
        {
            ("vmax", rest)
        } else if let Some(rest) = lower
            .strip_prefix("vmin(")
            .and_then(|s| s.strip_suffix(')'))
        {
            ("vmin", rest)
        } else if let Some(rest) = lower
            .strip_prefix("vavg(")
            .and_then(|s| s.strip_suffix(')'))
        {
            ("vavg", rest)
        } else {
            ("vmax", lower.as_str())
        };

    let target = plot
        .find_trace(inner)
        .or_else(|| plot.find_trace(&format!("v({inner})")))
        .or_else(|| plot.traces.first())?;
    let ys = target.values.magnitude();
    let m = measure_waveform(&plot.x, &ys).ok()?;
    match metric {
        "vpp" => Some(m.vpp),
        "vrms" => Some(m.rms),
        "vmin" => Some(m.min),
        "vavg" => Some(m.mean),
        _ => Some(m.max),
    }
}

fn escape_html(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    // Verify headless MVU state bus initializes cleanly
    let mut app_state = AppState::default();
    let _ = reduce(&mut app_state, Command::ClearDirty);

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

        SubCmd::Run {
            project,
            analysis,
            stop,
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
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            let cfg = match build_analysis(analysis, &stop) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            let (plot, elapsed_ms) = match run_sim_for_doc(&doc, &cfg) {
                Ok(res) => res,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(1);
                }
            };

            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&plot).unwrap_or_else(|_| "{}".to_string())
                );
            } else if csv {
                print!("{}", plot.x_name);
                for tr in &plot.traces {
                    print!(",{}", tr.name);
                }
                println!();
                let mags: Vec<Vec<f64>> =
                    plot.traces.iter().map(|t| t.values.magnitude()).collect();
                for (row, &xv) in plot.x.iter().enumerate() {
                    print!("{xv:e}");
                    for col in &mags {
                        print!(",{:e}", col.get(row).copied().unwrap_or(0.0));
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
            ExitCode::SUCCESS
        }

        SubCmd::Verify {
            project,
            spec,
            markdown,
        } => {
            let sch = match resolve_sch_path(&project) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            let spec_path = spec.unwrap_or_else(|| {
                sch.parent()
                    .unwrap_or_else(|| Path::new("."))
                    .join("probio.toml")
            });
            let config = if spec_path.is_file() {
                match ProbioConfig::load(&spec_path) {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("error parsing `{}`: {e}", spec_path.display());
                        return ExitCode::from(2);
                    }
                }
            } else {
                ProbioConfig::default()
            };
            let doc = match load_hierarchical_schematic(&sch) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            let analysis = AnalysisConfig::Transient {
                step_s: suggest_tran_step(2e-3, None),
                stop_s: 2e-3,
                start_s: 0.0,
                max_step_s: None,
                uic: false,
            };
            let (plot, elapsed_ms) = match run_sim_for_doc(&doc, &analysis) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(1);
                }
            };

            let mut rows = Vec::new();
            let mut all_pass = true;
            for s in &config.specs {
                let measured = evaluate_spec_expression(&plot, &s.expression);
                let pass = measured.is_some_and(|val| {
                    s.min.map_or(true, |lo| val >= lo) && s.max.map_or(true, |hi| val <= hi)
                });
                if !pass {
                    all_pass = false;
                }
                rows.push(SpecEvalRow {
                    name: s.name.clone(),
                    expression: s.expression.clone(),
                    measured,
                    min: s.min,
                    max: s.max,
                    pass,
                });
            }

            let mut md = format!(
                "# Probio Hardware Verification Report\n\n- **Schematic:** `{}`\n- **Runtime:** `{elapsed_ms:.1} ms` ({} traces)\n\n| Spec | Expression | Measured | Bounds | Status |\n|---|---|---|---|---|\n",
                sch.display(),
                plot.traces.len()
            );
            for r in &rows {
                let meas_s = r
                    .measured
                    .map_or_else(|| "N/A".to_string(), |v| format_engineering(v, Unit::Volt));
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
                md.push_str("| (No specs in probio.toml) | — | — | — | **PASS** |\n");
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

        SubCmd::ExportHtml { project, out } => {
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
            let title = escape_html(sch.file_name().and_then(|n| n.to_str()).unwrap_or("Probio"));
            let mut rows_html = String::new();
            for c in &doc.components {
                let _ = writeln!(
                    rows_html,
                    "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
                    escape_html(&c.reference),
                    escape_html(&c.value),
                    escape_html(&c.lib_id)
                );
            }
            let html = format!(
                "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Probio Review — {title}</title><style>body{{background:#070908;color:#F7F4EC;font-family:system-ui,sans-serif;padding:24px}}table{{border-collapse:collapse;width:100%}}th,td{{border:1px solid #1F2B25;padding:8px 10px;text-align:left}}th{{background:#111714;color:#2CF296}}</style></head><body><h1>Probio Design Review — {title}</h1><p>{} components · {} nets</p><table><thead><tr><th>RefDes</th><th>Value</th><th>Library Symbol</th></tr></thead><tbody>{rows_html}</tbody></table></body></html>",
                doc.components.len(),
                doc.nets.len()
            );
            if let Err(e) = fs::write(&out, html) {
                eprintln!("error writing HTML bundle: {e}");
                return ExitCode::from(2);
            }
            println!("Exported offline review bundle to {}", out.display());
            ExitCode::SUCCESS
        }
    }
}
