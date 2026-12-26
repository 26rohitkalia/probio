//! Headless CLI & Hardware CI Gate (`probio doctor`, `check`, `run`, `verify`, `export-html`).
//! 100% project-agnostic: zero hardcoded stop times, frequencies, or silent trace fallbacks.

// The list of MCP tools is one large `json!`.
#![recursion_limit = "256"]

mod board;
mod library;
mod loops;
mod mcp;
mod revision;

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::{Parser, Subcommand, ValueEnum};
use probio_app_core::changes::{Changes, Run, Version};
use probio_app_core::share::{checks_of, is_internal_trace_name, page, Shared};
use probio_core::dsp::{analyze_bode_stability, measure_waveform};
use probio_core::signal::{PlotData, TraceValues};
use probio_core::value::{format_engineering, parse_engineering_value};
use probio_core::Unit;
use probio_kicad::accepted::Accepted;
use probio_kicad::{
    audit_component_parameters, load_hierarchical_schematic, Assumptions, ChipLoad,
    ParameterSeverity, ProbioConfig, SchematicDocument, SpecAssertion,
};
use probio_sim::converters::ConverterGiven;
use probio_sim::copper::crosstalk::CrosstalkQuestion;
use probio_sim::copper::emission::EmissionQuestion;
use probio_sim::copper::impedance::ImpedanceQuestion;
use probio_sim::copper::memory::MemoryQuestion;
use probio_sim::copper::pairs::PairQuestion;
use probio_sim::copper::switching::{Given, LoopVerdict};
use probio_sim::copper::waveform::WaveQuestion;
use probio_sim::magnetics::Question;
use probio_sim::yield_bench::YieldQuestion;
use probio_sim::{
    build_spice_deck, check_board, check_spec, discover_environment, explain_net, name_traces,
    required_analysis, stress_reports, suggest_tran_step, AcSweepKind, AnalysisConfig, Basis,
    BoardCopper, BoardReport, CheckInput, DeckOptions, LimitedBy, ModelNote, Rail, SanitizePolicy,
    SpecResult, Supply, VerdictLevel, VirtualBenchElement, WarmWorkerClient, Why,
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
        /// Simulate the board: with the resistance, inductance and capacitance of its copper between
        /// the parts, instead of ideal wires
        #[arg(long)]
        board: bool,
        /// Also evaluate the board with every layout tool: pairs, crosstalk, emissions, temperature,
        /// switching loops and supplies. Only a certain problem fails the review.
        #[arg(long)]
        layout: bool,
        #[arg(long)]
        json: bool,
    },
    /// List the parts of a SPICE model library and try each of them in ngspice.
    /// Fails if a part named with `--part` can't be simulated.
    Library {
        /// Path to the library, such as `LM358.lib`
        file: PathBuf,
        /// Only this part
        #[arg(long)]
        part: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Solve the copper of the board between the parts: resistance, inductance and
    /// capacitance, from its tracks, zones, vias and layers.
    Copper {
        /// Path to `.kicad_pro`, `.kicad_sch`, or project directory
        project: PathBuf,
        /// Only this net
        #[arg(long)]
        net: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Evaluate the supply impedance at each chip: its capacitors at their effective
    /// value under DC bias, each at the end of its real route, and the ones it lacks.
    Supply {
        /// Path to `.kicad_pro`, `.kicad_sch`, or project directory
        project: PathBuf,
        /// Only this chip, such as `U1`
        #[arg(long)]
        part: Option<String>,
        /// Only this supply, such as `+3V3`
        #[arg(long)]
        net: Option<String>,
        /// Its voltage, if not in its name
        #[arg(long)]
        volts: Option<f64>,
        /// Permitted deviation of the supply, in percent
        #[arg(long, default_value_t = 5.0)]
        ripple: f64,
        /// Largest sudden change in the current of the chip, in milliamperes
        #[arg(long, default_value_t = 250.0)]
        step_ma: f64,
        /// Highest frequency to evaluate, in megahertz
        #[arg(long, default_value_t = 50.0)]
        up_to_mhz: f64,
        /// Output full structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Solve the temperature of the board, its tracks and its parts, and the effect of cooling
    /// options: vias, more copper, wider tracks.
    Heat {
        /// Path to `.kicad_pro`, `.kicad_sch`, or project directory
        project: PathBuf,
        /// Temperature of the air around the board, in °C. Default 25, or the value in the project
        #[arg(long, allow_negative_numbers = true)]
        air: Option<f64>,
        /// Highest permitted junction temperature, in °C. Default 125, or the value in the project
        #[arg(long)]
        limit: Option<f64>,
        /// Heat of a part in watts, such as `U3=1.2`, in place of what the simulation gives
        #[arg(long = "watts", value_parser = part_watts)]
        watts: Vec<(String, f64)>,
        /// Seconds that the load stays on, such as `10` or `500m`. Without it, always
        #[arg(long, value_parser = engineering)]
        pulse: Option<f64>,
        /// Seconds from one pulse to the next. Without it, there is one
        #[arg(long, requires = "pulse", value_parser = engineering)]
        period: Option<f64>,
        /// Transient stop time (e.g., `2m`, `500u`)
        #[arg(long, default_value = "2m")]
        stop: String,
        #[arg(long)]
        json: bool,
    },
    /// Evaluate the saturation and losses of an inductor, and list suitable cores.
    Inductor {
        /// Path to `.kicad_pro`, `.kicad_sch`, or project directory
        project: PathBuf,
        /// Reference of the inductor. Without it, the hardest worked one
        #[arg(long)]
        part: Option<String>,
        /// Saturation current from its datasheet, in amperes
        #[arg(long)]
        saturates: Option<f64>,
        /// Core it is wound on, such as `RM8`. Without it, it is a finished inductor
        #[arg(long)]
        core: Option<String>,
        /// Core material: N87, N97, 3C90 or 3C94
        #[arg(long)]
        material: Option<String>,
        /// Number of turns. Without it, the best is found
        #[arg(long)]
        turns: Option<u32>,
        /// Resistance of the winding in ohms. Without it, copper fills the window
        #[arg(long)]
        ohms: Option<f64>,
        /// Temperature of the air, in °C
        #[arg(long, default_value_t = 25.0, allow_negative_numbers = true)]
        air: f64,
        /// Highest permitted core temperature, in °C
        #[arg(long, default_value_t = 100.0)]
        limit: f64,
        /// Transient stop time (e.g., `2m`, `500u`)
        #[arg(long, default_value = "2m")]
        stop: String,
        #[arg(long)]
        json: bool,
    },
    /// Compute how many boards miss a limit when their parts vary, which parts dominate, and
    /// which tighter tolerances suffice.
    Yield {
        /// Path to `.kicad_pro`, `.kicad_sch`, or project directory
        project: PathBuf,
        /// Net that is evaluated
        #[arg(long)]
        net: String,
        /// What is measured on it: rms, avg, vpp, max or min
        #[arg(long, default_value = "rms")]
        measure: String,
        /// Permitted deviation from the nominal result, in percent. 10 without any limit
        #[arg(long)]
        allow: Option<f64>,
        /// Lowest result that passes, in volts
        #[arg(long, allow_negative_numbers = true)]
        low: Option<f64>,
        /// Highest result that passes, in volts
        #[arg(long, allow_negative_numbers = true)]
        high: Option<f64>,
        /// Another tolerance in percent, such as `R1=0.1`. Can be given more than once
        #[arg(long = "tolerance", value_name = "PART=PERCENT")]
        tolerances: Vec<String>,
        /// About how many simulations to run
        #[arg(long, default_value_t = 60)]
        runs: usize,
        /// Transient stop time (e.g., `2m`, `500u`)
        #[arg(long, default_value = "2m")]
        stop: String,
        #[arg(long)]
        json: bool,
    },
    /// Solve the waveform of a net at its receivers, with the driver from its IBIS file
    ///
    /// Files, the driving part and its model are read from probio.toml: `ibis_file` of a part, `driven_by`,
    /// `driver_model` and `hertz` of a net
    Waveform {
        /// Path to `.kicad_pro`, `.kicad_sch`, or project directory
        project: PathBuf,
        /// The first clock if not given
        #[arg(long)]
        net: Option<String>,
        /// Try a resistor next to the driver, in ohms
        #[arg(long)]
        series: Option<f64>,
        /// Solve the vias of the net in 3D, with the planes, openings and ground vias around them. Takes
        /// some seconds for each
        #[arg(long = "3d")]
        in_3d: bool,
        #[arg(long)]
        json: bool,
    },
    /// Compare the delays between a controller and its memory, lane by lane, and solve what is left of a bit
    /// when data are written to DDR3 or DDR4.
    /// Kind, rate, termination and files are read from probio.toml: `memory_kind`, `memory_rate` (MT/s),
    /// `odt_ohms` and `strobe_error_seconds` of the memory, `ibis_file` and `driver_model` of either part
    Memory {
        /// Path to `.kicad_pro`, `.kicad_sch`, or project directory
        project: PathBuf,
        /// The memory, such as U7. The first on the board if not given
        #[arg(long)]
        part: Option<String>,
        /// A net of the memory
        #[arg(long)]
        net: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Solve the loop gain of the step-down converters: phase margin and crossover, averaged over a
    /// switching period, with the range that the chip and the capacitors leave open.
    Loop {
        /// Path to `.kicad_pro`, `.kicad_sch`, or project directory
        project: PathBuf,
        /// Any part with a feedback pin, such as U3 or an op-amp. All step-down converters if not given
        #[arg(long)]
        part: Option<String>,
        /// Load in amps. Half of the rated current if not given
        #[arg(long)]
        load: Option<f64>,
        /// Switching frequency in Hz, if the chip is not known
        #[arg(long)]
        clock: Option<f64>,
        /// Transconductance of the error amplifier in A/V, if the chip is not known
        #[arg(long)]
        amplifier: Option<f64>,
        /// Transconductance from the compensation pin to the switch current in A/V, if the chip is not known
        #[arg(long)]
        power: Option<f64>,
        #[arg(long)]
        json: bool,
    },
    /// Solve the impedance of a net or a pair along its tracks, say whether it matters at its length,
    /// and which width would be right.
    Impedance {
        /// Path to `.kicad_pro`, `.kicad_sch`, or project directory
        project: PathBuf,
        /// Net, or one half of a pair. The longest pair or net if not given
        #[arg(long)]
        net: Option<String>,
        /// Target impedance, in ohms. If not given, that of its net class, or for a pair that of its interface
        #[arg(long)]
        target: Option<f64>,
        /// Rise time of the signal, such as `2n`. 1 ns if not given
        #[arg(long)]
        rise: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Solve the voltage that neighbouring tracks couple into a net, and the effect of fixes.
    Crosstalk {
        /// Path to `.kicad_pro`, `.kicad_sch`, or project directory
        project: PathBuf,
        /// Net that is disturbed. Most critical on the board if not given
        #[arg(long)]
        net: Option<String>,
        /// Permitted disturbance, such as `50m`. 400 mV if not given
        #[arg(long)]
        limit: Option<String>,
        /// Rise time of its neighbours, such as `2n`. 1 ns if not given
        #[arg(long)]
        rise: Option<String>,
        /// Swing of its neighbours in volts. 3.3 V if not given
        #[arg(long)]
        swing: Option<f64>,
        #[arg(long)]
        json: bool,
    },
    /// Evaluate the differential pairs of a board: impedance, match, vias,
    /// planes, and the eye at the far end
    Pairs {
        /// Path to `.kicad_pro`, `.kicad_sch`, or project directory
        project: PathBuf,
        /// One half of the pair. The most critical pair if not given
        #[arg(long)]
        net: Option<String>,
        /// Its interface, if detected incorrectly: usb-high, usb-full, ethernet-1000, ethernet-100, can, lvds, usb-super, pcie, sata, hdmi, display-port, mipi
        #[arg(long)]
        kind: Option<String>,
        /// Touchstone file (.s2p, .s4p, .ts) of the cable or connector at the far end
        #[arg(long)]
        cable: Option<PathBuf>,
        /// Solve the vias of the net in 3D, with the planes, openings and ground vias around them. Takes
        /// some seconds for each
        #[arg(long = "3d", requires = "net")]
        in_3d: bool,
        #[arg(long)]
        json: bool,
    },
    /// Solve an upper bound for the radiation of a board with its cables, against the limits, and
    /// the tracks that cause it. It does not replace a chamber test.
    Emissions {
        /// Path to `.kicad_pro`, `.kicad_sch`, or project directory
        project: PathBuf,
        /// Limits to compare with: cispr-b, cispr-a, fcc-b or fcc-a. Default cispr-b, or the value in the project
        #[arg(long)]
        standard: Option<String>,
        /// A repeating signal as net=frequency[,volts[,edge]], such as `SCK=8M,3.3,2n`. Can be given
        /// more than once
        #[arg(long = "signal", value_name = "NET=HERTZ")]
        signals: Vec<String>,
        /// Connectors with a cable, such as `J1,J2`, or `none`. Detected if not given
        #[arg(long)]
        cables: Option<String>,
        /// Simulate for so long first, to find the signals (e.g., `2m`, `500u`)
        #[arg(long)]
        stop: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Solve the switching loop of every regulator and half bridge on the board: its inductance,
    /// an estimate of the ringing, and layout changes with their effect.
    Switching {
        /// Path to `.kicad_pro`, `.kicad_sch`, or project directory
        project: PathBuf,
        /// Only this stage, such as `U1`
        #[arg(long)]
        stage: Option<String>,
        /// Voltage it switches, if not in the name of its supply
        #[arg(long)]
        volts: Option<f64>,
        /// Switching time, in nanoseconds
        #[arg(long)]
        edge_ns: Option<f64>,
        /// Capacitance of its switch node, in picofarads
        #[arg(long)]
        node_pf: Option<f64>,
        #[arg(long)]
        json: bool,
    },
    /// Explain the voltage of a net, part by part back to its source.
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
        /// Simulate the board: with the resistance, inductance and capacitance of its copper between
        /// the parts, instead of ideal wires
        #[arg(long)]
        board: bool,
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
    /// List the changes since a git revision: parts, wiring, voltages, findings and limits.
    /// Fails if there is a new problem or a limit is no longer met.
    Changes {
        #[arg(default_value = ".")]
        project: PathBuf,
        /// What to compare with: a commit, a branch or a tag.
        #[arg(long, default_value = "HEAD")]
        from: String,
        /// The newer version. Without it, the files as they are now.
        #[arg(long)]
        to: Option<String>,
        #[arg(long, value_enum, default_value_t = CliAnalysis::Tran)]
        analysis: CliAnalysis,
        #[arg(long, default_value = "2m")]
        stop: String,
        /// Write the report to this file as well.
        #[arg(long)]
        markdown: Option<PathBuf>,
    },
    /// Simulate and write one HTML file with the schematic, waveforms, checks and limits, for any browser.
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

#[derive(Clone, Copy)]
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
    // A bare file name has no folder, in which the files that belong to it would be looked for.
    let input = std::path::absolute(input).map_err(|e| format!("`{}`: {e}", input.display()))?;
    if input.is_dir() {
        let mut pro_files = Vec::new();
        let mut sch_files = Vec::new();
        if let Ok(entries) = fs::read_dir(&input) {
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
        Ok(input)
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

/// `U3=1.2` or `U3=800m`.
fn engineering(text: &str) -> Result<f64, String> {
    let value = parse_engineering_value(text).map_err(|e| e.to_string())?;
    Ok(value.value)
}

fn part_watts(text: &str) -> Result<(String, f64), String> {
    let (part, watts) = text.split_once('=').ok_or("write it as U3=1.2")?;
    let watts = parse_engineering_value(watts)
        .map_err(|e| e.to_string())?
        .value;
    Ok((part.trim().to_string(), watts))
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
                    " before the thermal limit"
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
/// What the project says about its nets, parts and surroundings. What can't be used is said.
fn assumptions(sch_path: &Path) -> Result<Assumptions, String> {
    let config = sch_path.with_file_name("probio.toml");
    if !config.is_file() {
        return Ok(Assumptions::default());
    }
    let all = ProbioConfig::load(&config)
        .map_err(|e| format!("{} can't be read: {e}", config.display()))?
        .assumptions;
    for fault in all.faults() {
        eprintln!("warning: {fault}");
    }
    Ok(all)
}

/// Findings of the review that the project accepts.
fn accepted_findings(sch_path: &Path) -> Result<Vec<Accepted>, String> {
    let config = sch_path.with_file_name("probio.toml");
    if !config.is_file() {
        return Ok(Vec::new());
    }
    ProbioConfig::load(&config)
        .map(|c| c.accepted)
        .map_err(|e| format!("{} can't be read: {e}", config.display()))
}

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
    board: bool,
) -> Result<SimRun, String> {
    let env = discover_environment();
    let worker_bin = env
        .worker_bin_path
        .ok_or_else(|| "probio-sim-worker binary not found (run `probio doctor`)".to_string())?;
    let project_dir = sch_path.parent().map(Path::to_path_buf);
    let allowed_roots = project_dir.iter().cloned().collect::<Vec<_>>();
    let (loads, copper) = board_facts(sch_path)?;
    let wiring = board
        .then(|| board::wiring(sch_path, doc, copper.as_ref()))
        .transpose()?;
    let opts = DeckOptions {
        wiring: wiring.map(Arc::new),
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
    let (db, _log, elapsed_ms, chips) = client
        .run_deck_with_chips(&gen.spice_deck, &gen.chips, "cli_run")
        .map_err(|e| format!("simulation failed: {e}"))?;
    let mut plot = db
        .plots
        .into_iter()
        .next()
        .ok_or_else(|| "simulation returned no plots".to_string())?;
    name_traces(doc, &mut plot);
    let stress = stress_reports(doc, &plot, &gen.ammeter_branches);
    let checks = check_board(&CheckInput {
        doc,
        edits: &opts.value_overrides,
        plot: Some(&plot),
        ammeter_branches: &gen.ammeter_branches,
        model_notes: &gen.model_notes,
        rails: &gen.rails,
        stress: &stress,
        mcu_specs: &gen.chips.mcus,
        chips: &chips,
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

type Runs = Vec<(CliAnalysis, SimRun)>;

/// Check every spec. Each analysis they need is run once and kept in `runs`.
fn run_specs(
    sch: &Path,
    doc: &SchematicDocument,
    specs: &[SpecAssertion],
    flags: &AnalysisFlags<'_>,
    ac_source: Option<&str>,
    runs: &mut Runs,
) -> Result<Vec<SpecResult>, String> {
    let mut rows = Vec::with_capacity(specs.len());
    for spec in specs {
        let kind = CliAnalysis::for_spec(spec, flags.kind)?;
        if !runs.iter().any(|(k, _)| *k == kind) {
            let cfg = build_analysis(&AnalysisFlags { kind, ..*flags })?;
            runs.push((
                kind,
                run_sim_for_doc(sch, doc, &cfg, ac_source.map(String::from), false)?,
            ));
        }
        if let Some((_, run)) = runs.iter().find(|(k, _)| *k == kind) {
            rows.push(check_spec(spec, &run.plot, &run.ammeters));
        }
    }
    Ok(rows)
}

/// One version of a project, simulated and held to `specs`.
struct Tried {
    doc: SchematicDocument,
    run: Result<(Runs, Vec<SpecResult>), String>,
}

impl Tried {
    fn version(&self) -> Version<'_> {
        Version {
            doc: &self.doc,
            run: self.run.as_ref().ok().and_then(|(runs, limits)| {
                let (_, first) = runs.first()?;
                Some(Run {
                    plot: &first.plot,
                    checks: &first.checks,
                    limits,
                })
            }),
        }
    }
}

fn try_version(
    project: &Path,
    specs: &[SpecAssertion],
    flags: &AnalysisFlags<'_>,
) -> Result<Tried, String> {
    let sch = resolve_sch_path(project)?;
    let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
    let mut runs = Vec::new();
    let run = build_analysis(flags)
        .and_then(|cfg| run_sim_for_doc(&sch, &doc, &cfg, None, false))
        .and_then(|first| {
            runs.push((flags.kind, first));
            run_specs(&sch, &doc, specs, flags, None, &mut runs)
        })
        .map(|rows| (runs, rows));
    Ok(Tried { doc, run })
}

/// The limits in the `probio.toml` next to a project. None if there is no such file.
fn limits_of(project: &Path) -> Result<Vec<SpecAssertion>, String> {
    let file = resolve_sch_path(project)?.with_file_name("probio.toml");
    if !file.is_file() {
        return Ok(Vec::new());
    }
    ProbioConfig::load(&file)
        .map(|c| c.specs)
        .map_err(|e| format!("`{}`: {e}", file.display()))
}

/// Compare two versions. The report, and whether the newer one is worse.
fn what_changed(
    project: &Path,
    from: &str,
    to: Option<&str>,
    flags: &AnalysisFlags<'_>,
) -> Result<(String, bool), String> {
    let old = revision::check_out(project, from)?;
    let newer = to.map(|r| revision::check_out(project, r)).transpose()?;
    let new = newer.as_ref().map_or(project, |c| c.project.as_path());
    let specs = limits_of(new)?;
    let (before, after) = std::thread::scope(|s| {
        let before = s.spawn(|| try_version(&old.project, &specs, flags));
        let after = try_version(new, &specs, flags);
        (before.join(), after)
    });
    let before = before.map_err(|_| "comparing failed".to_string())??;
    let after = after?;
    let note = match (&before.run, &after.run) {
        (Ok(_), Ok(_)) => None,
        (Err(e), Err(_)) => Some(format!(
            "Neither version could be simulated, so only the circuits are compared: {e}"
        )),
        (Ok(_), Err(e)) => Some(format!(
            "The earlier version simulates, this one does not: {e}"
        )),
        (Err(e), Ok(_)) => Some(format!(
            "This version simulates, the earlier one does not: {e}"
        )),
    };
    let mut changes = Changes::between(before.version(), after.version());
    changes.broke = before.run.is_ok() && after.run.is_err();
    let title = format!(
        "What changed since {from}{}",
        to.map_or_else(String::new, |t| format!(", up to {t}"))
    );
    Ok((
        changes.to_markdown(&title, note.as_deref()),
        changes.is_worse(),
    ))
}

/// `probio run … | head` stops reading early. That is no reason for a message about a crash.
fn end_quietly_when_nobody_reads() {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let said = info.payload().downcast_ref::<String>();
        if said.is_some_and(|s| s.starts_with("failed printing to std")) {
            std::process::exit(141);
        }
        usual(info);
    }));
}

/// Windows gives the first thread 1 MB, which an unoptimised build with all its commands goes beyond.
const STACK_BYTES: usize = 16 << 20;

fn main() -> ExitCode {
    end_quietly_when_nobody_reads();
    let work = std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(run);
    match work.map(std::thread::JoinHandle::join) {
        Ok(Ok(code)) => code,
        // What went wrong was printed by the thread.
        Ok(Err(_)) => ExitCode::from(101),
        Err(e) => {
            eprintln!("error: no thread to work on: {e}");
            ExitCode::from(2)
        }
    }
}

fn run() -> ExitCode {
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
            board,
            layout,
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
                let run = run_sim_for_doc(&sch, &doc, &cfg, None, board)?;
                let areas = layout
                    .then(|| board::review_layout(&sch, &doc, Some(&run)))
                    .transpose()?;
                Ok((run, doc.assumed_ground, areas, accepted_findings(&sch)?))
            });
            let (mut run, zero, mut areas, accepted) = match run {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            let had_problem = board::has_problem(&run.checks);
            let accepted = board::take_accepted(
                &mut run.checks.findings,
                areas.as_deref_mut().unwrap_or_default(),
                &accepted,
            );
            if json {
                let mut all = serde_json::to_value(&run.checks).unwrap_or_default();
                all["accepted"] = serde_json::json!(accepted);
                if let Some(areas) = &areas {
                    all["layout"] = serde_json::json!(areas);
                }
                println!("{all:#}");
            } else {
                if let Some(zero) = zero {
                    println!("Voltages are measured against {zero}, because no net is named GND.");
                }
                print_checks(&run.checks);
                if let Some(areas) = &areas {
                    board::print_layout(areas);
                }
                board::print_accepted(&accepted);
                warn_about_models(&run.model_notes);
            }
            let layout = areas.iter().flatten().flat_map(|a| &a.judged);
            // A verdict that no finding explains stands.
            let failed = run.checks.verdict.level == VerdictLevel::Problem
                && (board::has_problem(&run.checks) || !had_problem);
            if failed || layout.into_iter().any(|j| j.verdict == LoopVerdict::Bad) {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }

        SubCmd::Library { file, part, json } => {
            // The user named the file, so what it includes from beside it may be read too.
            let beside = file
                .canonicalize()
                .ok()
                .and_then(|f| f.parent().map(Path::to_path_buf));
            let may_read = |p: &Path| {
                p.canonicalize()
                    .is_ok_and(|p| beside.as_ref().is_some_and(|b| p.starts_with(b)))
            };
            match library::report(&file, part.as_deref(), &may_read) {
                Ok(r) => {
                    if json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&r).unwrap_or_else(|_| "{}".to_string())
                        );
                    } else {
                        library::print(&r);
                    }
                    if part.is_some() && r.parts.iter().any(|p| p.problem.is_some()) {
                        return ExitCode::from(1);
                    }
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            }
            ExitCode::SUCCESS
        }
        SubCmd::Copper { project, net, json } => {
            let answer = resolve_sch_path(&project).and_then(|sch| {
                let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
                let (_, copper) = board_facts(&sch)?;
                board::report(&board::wiring(&sch, &doc, copper.as_ref())?, net.as_deref())
            });
            match answer {
                Ok(r) if json => println!(
                    "{}",
                    serde_json::to_string_pretty(&r).unwrap_or_else(|_| "{}".to_string())
                ),
                Ok(r) => board::print(&r),
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            }
            ExitCode::SUCCESS
        }
        SubCmd::Supply {
            project,
            part,
            net,
            volts,
            ripple,
            step_ma,
            up_to_mhz,
            json,
        } => {
            let answer = resolve_sch_path(&project).and_then(|sch| {
                let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
                let (_, copper) = board_facts(&sch)?;
                let ask = board::SupplyAsk {
                    part: part.as_deref(),
                    net: net.as_deref(),
                    volts,
                    share: ripple / 100.0,
                    amps: step_ma / 1e3,
                    up_to_hz: up_to_mhz * 1e6,
                    fixes: true,
                    most: usize::MAX,
                };
                board::supply(&doc, copper.as_ref(), &ask)
            });
            match answer {
                Ok(found) if json => println!(
                    "{}",
                    serde_json::to_string_pretty(&found).unwrap_or_else(|_| "{}".to_string())
                ),
                Ok(found) => board::print_supply(&found),
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            }
            ExitCode::SUCCESS
        }
        SubCmd::Inductor {
            project,
            part,
            saturates,
            core,
            material,
            turns,
            ohms,
            air,
            limit,
            stop,
            json,
        } => {
            let question = Question {
                part,
                core,
                material,
                turns,
                saturates_a: saturates,
                ohm: ohms,
                air_c: Some(air),
                limit_c: Some(limit),
            };
            let answer = resolve_sch_path(&project).and_then(|sch| {
                let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
                board::inductor(&sch, &doc, &question, &stop)
            });
            match answer {
                Ok(found) if json => println!(
                    "{}",
                    serde_json::to_string_pretty(&found).unwrap_or_else(|_| "{}".to_string())
                ),
                Ok(found) => board::print_inductor(&found),
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            }
            ExitCode::SUCCESS
        }
        SubCmd::Yield {
            project,
            net,
            measure,
            allow,
            low,
            high,
            tolerances,
            runs,
            stop,
            json,
        } => {
            let answer = resolve_sch_path(&project).and_then(|sch| {
                let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
                let question = YieldQuestion {
                    net,
                    measure: board::measure(&measure)?,
                    allow_pct: allow,
                    low,
                    high,
                    runs: Some(runs),
                    seed: None,
                    tolerances: tolerances
                        .iter()
                        .map(|t| board::tolerance(t))
                        .collect::<Result<_, _>>()?,
                };
                board::yield_of(&sch, &doc, &question, &stop)
            });
            match answer {
                Ok(found) if json => println!(
                    "{}",
                    serde_json::to_string_pretty(&found).unwrap_or_else(|_| "{}".to_string())
                ),
                Ok(found) => board::print_yield(&found),
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            }
            ExitCode::SUCCESS
        }
        SubCmd::Impedance {
            project,
            net,
            target,
            rise,
            json,
        } => {
            let answer = resolve_sch_path(&project).and_then(|sch| {
                let edge_s = rise
                    .map(|r| parse_engineering_value(&r).map(|v| v.value))
                    .transpose()
                    .map_err(|e| e.to_string())?;
                let question = ImpedanceQuestion {
                    net,
                    target_ohm: target,
                    edge_s,
                    ..ImpedanceQuestion::default()
                };
                board::impedance(&sch, &question)
            });
            match answer {
                Ok((found, _)) if json => println!(
                    "{}",
                    serde_json::to_string_pretty(&found).unwrap_or_else(|_| "{}".to_string())
                ),
                Ok((found, nets)) => board::print_impedance(&found, &nets),
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            }
            ExitCode::SUCCESS
        }
        SubCmd::Waveform {
            project,
            net,
            series,
            in_3d,
            json,
        } => {
            let answer = resolve_sch_path(&project).and_then(|sch| {
                let question = WaveQuestion {
                    net,
                    series_ohm: series,
                    in_3d,
                    ..WaveQuestion::default()
                };
                board::waveform(&sch, &question)
            });
            match answer {
                Ok(found) if json => println!(
                    "{}",
                    serde_json::to_string_pretty(&found).unwrap_or_else(|_| "{}".to_string())
                ),
                Ok(found) => board::print_waveform(&found),
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            }
            ExitCode::SUCCESS
        }
        SubCmd::Loop {
            project,
            part,
            load,
            clock,
            amplifier,
            power,
            json,
        } => {
            let given = ConverterGiven {
                load_amps: load,
                clock_hz: clock,
                amp_siemens: amplifier,
                power_siemens: power,
            };
            let answer = resolve_sch_path(&project)
                .and_then(|sch| loops::loops(&sch, part.as_deref(), &given));
            match answer {
                Ok(found) if json => println!(
                    "{}",
                    serde_json::to_string_pretty(&found).unwrap_or_else(|_| "[]".to_string())
                ),
                Ok(found) => loops::print_loops(&found),
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            }
            ExitCode::SUCCESS
        }
        SubCmd::Memory {
            project,
            part,
            net,
            json,
        } => {
            let answer = resolve_sch_path(&project).and_then(|sch| {
                let question = MemoryQuestion {
                    part,
                    net,
                    ..MemoryQuestion::default()
                };
                board::memory(&sch, &question)
            });
            match answer {
                Ok(found) if json => println!(
                    "{}",
                    serde_json::to_string_pretty(&found).unwrap_or_else(|_| "{}".to_string())
                ),
                Ok(found) => board::print_memory(&found),
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            }
            ExitCode::SUCCESS
        }
        SubCmd::Crosstalk {
            project,
            net,
            limit,
            rise,
            swing,
            json,
        } => {
            let number = |text: Option<String>| {
                text.map(|t| parse_engineering_value(&t).map(|v| v.value))
                    .transpose()
                    .map_err(|e| e.to_string())
            };
            let answer = resolve_sch_path(&project).and_then(|sch| {
                let question = CrosstalkQuestion {
                    net,
                    edge_s: number(rise)?,
                    swing_v: swing,
                    limit_v: number(limit)?,
                    ..CrosstalkQuestion::default()
                };
                board::crosstalk(&sch, &question)
            });
            match answer {
                Ok(found) if json => println!(
                    "{}",
                    serde_json::to_string_pretty(&found).unwrap_or_else(|_| "{}".to_string())
                ),
                Ok(found) => board::print_crosstalk(&found),
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            }
            ExitCode::SUCCESS
        }
        SubCmd::Pairs {
            project,
            net,
            kind,
            cable,
            in_3d,
            json,
        } => {
            let answer = resolve_sch_path(&project).and_then(|sch| {
                let kind = kind.as_deref().map(board::pair_kind).transpose()?;
                // As typed, it is relative to where the user is, not to the project.
                let cable = cable
                    .map(|c| {
                        c.canonicalize()
                            .map_err(|e| format!("{}: {e}", c.display()))
                    })
                    .transpose()?;
                let question = PairQuestion {
                    net,
                    kind,
                    cable_file: cable.map(|c| c.to_string_lossy().into_owned()),
                    in_3d,
                    ..PairQuestion::default()
                };
                board::pairs(&sch, &question)
            });
            match answer {
                Ok(found) if json => println!(
                    "{}",
                    serde_json::to_string_pretty(&found).unwrap_or_else(|_| "{}".to_string())
                ),
                Ok(found) => board::print_pairs(&found),
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            }
            ExitCode::SUCCESS
        }
        SubCmd::Emissions {
            project,
            standard,
            signals,
            cables,
            stop,
            json,
        } => {
            let answer = resolve_sch_path(&project).and_then(|sch| {
                let question = EmissionQuestion {
                    standard: standard.as_deref().map(board::standard).transpose()?,
                    cables: cables.map(|c| {
                        c.split(',')
                            .map(|p| p.trim().to_string())
                            .filter(|p| !p.is_empty() && p != "none")
                            .collect()
                    }),
                    signals: signals
                        .iter()
                        .map(|s| board::signal(s))
                        .collect::<Result<_, _>>()?,
                    tried: Vec::new(),
                };
                board::emissions(&sch, &question, stop.as_deref())
            });
            match answer {
                Ok(found) if json => println!(
                    "{}",
                    serde_json::to_string_pretty(&found).unwrap_or_else(|_| "{}".to_string())
                ),
                Ok(found) => board::print_emissions(&found),
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            }
            ExitCode::SUCCESS
        }
        SubCmd::Heat {
            project,
            air,
            limit,
            watts,
            pulse,
            period,
            stop,
            json,
        } => {
            let answer = resolve_sch_path(&project).and_then(|sch| {
                let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
                let watts = watts.into_iter().collect();
                let pulse = probio_sim::copper::cooling::Pulse {
                    on_s: pulse,
                    period_s: period,
                };
                board::heat(&sch, &doc, [air, limit], watts, &stop, true, pulse)
            });
            match answer {
                Ok(found) if json => println!(
                    "{}",
                    serde_json::to_string_pretty(&found).unwrap_or_else(|_| "{}".to_string())
                ),
                Ok(found) => board::print_heat(&found),
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            }
            ExitCode::SUCCESS
        }
        SubCmd::Switching {
            project,
            stage,
            volts,
            edge_ns,
            node_pf,
            json,
        } => {
            let answer = resolve_sch_path(&project).and_then(|sch| {
                let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
                let (_, copper) = board_facts(&sch)?;
                let given = Given {
                    rail_volts: volts,
                    edge_ns,
                    node_pf,
                }
                .checked()?;
                board::switching(&doc, copper.as_ref(), stage.as_deref(), &given, true)
            });
            match answer {
                Ok(loops) if json => println!(
                    "{}",
                    serde_json::to_string_pretty(&loops).unwrap_or_else(|_| "[]".to_string())
                ),
                Ok(loops) => board::print_switching(&loops),
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            }
            ExitCode::SUCCESS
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
                let run = run_sim_for_doc(&sch, &doc, &cfg, None, false)?;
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
                        chips: &probio_sim::ChipStates::default(),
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
            board,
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
            let run = match run_sim_for_doc(&sch, &doc, &cfg, ac_source, board) {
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
                    if is_internal_trace_name(&tr.name) {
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
                    .filter(|t| !is_internal_trace_name(&t.name))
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
                    if is_internal_trace_name(&tr.name) {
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
            let flags = AnalysisFlags {
                kind: analysis,
                stop: &stop,
                start: &start,
                max_step: max_step.as_deref(),
                uic,
                f_start: &f_start,
                f_stop: &f_stop,
                points,
            };
            let mut runs = Vec::new();
            let rows = match run_specs(
                &sch,
                &doc,
                &config.specs,
                &flags,
                ac_source.as_deref(),
                &mut runs,
            ) {
                Ok(rows) => rows,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(1);
                }
            };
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

        SubCmd::Changes {
            project,
            from,
            to,
            analysis,
            stop,
            markdown,
        } => {
            let flags = AnalysisFlags {
                kind: analysis,
                stop: &stop,
                start: "0",
                max_step: None,
                uic: false,
                f_start: "10",
                f_stop: "1Meg",
                points: 35,
            };
            let (report, worse) = match what_changed(&project, &from, to.as_deref(), &flags) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            println!("{report}");
            if let Some(file) = markdown {
                if let Err(e) = fs::write(&file, &report) {
                    eprintln!("error writing `{}`: {e}", file.display());
                    return ExitCode::from(2);
                }
            }
            ExitCode::from(u8::from(worse))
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
            let run = match run_sim_for_doc(&sch, &doc, &cfg, None, false) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(1);
                }
            };
            warn_about_models(&run.model_notes);
            let file = sch
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join("probio.toml");
            let project = if file.is_file() {
                match ProbioConfig::load(&file) {
                    Ok(c) => Some(c),
                    Err(e) => {
                        eprintln!("error parsing `{}`: {e}", file.display());
                        return ExitCode::from(2);
                    }
                }
            } else {
                None
            };
            let (specs, probes) = project.map_or_else(Default::default, |c| (c.specs, c.probes));
            let limits = specs
                .into_iter()
                .map(|spec| {
                    let here = CliAnalysis::for_spec(&spec, analysis).is_ok_and(|k| k == analysis);
                    let result = here.then(|| check_spec(&spec, &run.plot, &run.ammeters));
                    (spec, result)
                })
                .collect();
            let shared = Shared {
                title: sch
                    .file_stem()
                    .map_or_else(String::new, |s| s.to_string_lossy().into_owned()),
                made: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0)),
                checks: checks_of(&run.checks),
                limits,
                probes,
                stand_ins: describe_notes(&run.model_notes),
                ..Shared::default()
            };
            let html = page(&shared, &doc, Some(&run.plot));
            if let Err(e) = fs::write(&out, html) {
                eprintln!("error writing `{}`: {e}", out.display());
                return ExitCode::from(2);
            }
            println!("Wrote {}. It opens in any browser.", out.display());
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
