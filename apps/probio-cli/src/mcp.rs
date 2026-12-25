//! Pure-Rust, Offline-First Local Model Context Protocol (MCP) Server (`FR-DSP-09`).
//!
//! Runs via `probio mcp [--workspace <dir>]` over JSON-RPC 2.0 stdio with zero Node.js,
//! zero cloud network calls, and strict canonicalized workspace path confinement.

use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use probio_app_core::share::is_internal_trace_name;
use probio_core::calculators::{
    calc_buck_converter, calc_opamp_gain, calc_pcb_trace, calc_rc_filter, calc_voltage_divider,
};
use probio_core::dsp::measure_waveform;
use probio_core::signal::TraceValues;
use probio_core::value::{format_engineering, parse_engineering_value, ESeries};
use probio_core::ComponentId;
use probio_kicad::{
    audit_component_parameters, load_hierarchical_schematic, plan_project_patches, ComponentClass,
    ParameterSeverity, ProbioConfig, SymbolPatch,
};
use probio_sim::copper::crosstalk::CrosstalkQuestion;
use probio_sim::copper::emission::EmissionQuestion;
use probio_sim::copper::impedance::ImpedanceQuestion;
use probio_sim::copper::pairs::PairQuestion;
use probio_sim::copper::supply::{UP_TO_HZ, USUAL_SHARE, USUAL_STEP_A};
use probio_sim::copper::switching::Given;
use probio_sim::magnetics::{Question, CORES, MATERIALS};
use probio_sim::yield_bench::YieldQuestion;
use probio_sim::{
    build_spice_deck, check_board, check_spec, discover_environment, explain_net, name_traces,
    required_analysis, stress_reports, suggest_tran_step, AcSweepKind, AnalysisConfig, CheckInput,
    DeckOptions, FaultMode, SanitizePolicy, VirtualBenchElement, WarmWorkerClient,
};
use serde_json::{json, Value};

use crate::resolve_sch_path;

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// Canonicalize `requested` and enforce that it stays strictly inside `workspace_root`.
pub fn resolve_scoped_path(workspace_root: &Path, requested: &str) -> Result<PathBuf, String> {
    let canon_root = fs::canonicalize(workspace_root)
        .map_err(|e| format!("invalid workspace root `{}`: {e}", workspace_root.display()))?;
    let candidate = {
        let p = PathBuf::from(requested);
        if p.is_absolute() {
            p
        } else {
            canon_root.join(p)
        }
    };
    let canon_target = fs::canonicalize(&candidate)
        .map_err(|e| format!("path `{}` could not be resolved: {e}", candidate.display()))?;
    if !canon_target.starts_with(&canon_root) {
        return Err(format!(
            "access denied: `{}` escapes authorized workspace `{}`",
            canon_target.display(),
            canon_root.display()
        ));
    }
    Ok(canon_target)
}

/// Run the local MCP server loop reading JSON-RPC 2.0 lines from `stdin` and writing to `stdout`.
pub fn serve_stdio(workspace_root: &Path) -> Result<(), String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    serve_streams(workspace_root, &mut reader, &mut writer)
}

/// Transport-agnostic JSON-RPC 2.0 MCP handler (directly unit-testable with in-memory buffers!).
pub fn serve_streams<R: BufRead, W: Write>(
    workspace_root: &Path,
    reader: &mut R,
    writer: &mut W,
) -> Result<(), String> {
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Support optional LSP/MCP Content-Length header framing in addition to NDJSON
        let payload_str = if let Some(rest) = trimmed
            .strip_prefix("Content-Length:")
            .or_else(|| trimmed.strip_prefix("content-length:"))
        {
            let len: usize = rest.trim().parse().unwrap_or(0);
            // Consume headers until blank line
            loop {
                line.clear();
                let hn = reader.read_line(&mut line).map_err(|e| e.to_string())?;
                if hn == 0 || line.trim().is_empty() {
                    break;
                }
            }
            let mut buf = vec![0_u8; len];
            reader
                .read_exact(&mut buf)
                .map_err(|e| format!("failed reading framed MCP body: {e}"))?;
            String::from_utf8(buf).map_err(|e| e.to_string())?
        } else {
            trimmed.to_string()
        };

        let req: Value = match serde_json::from_str(&payload_str) {
            Ok(v) => v,
            Err(e) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("parse error: {e}") }
                });
                writeln!(writer, "{err_resp}").map_err(|ioe| ioe.to_string())?;
                writer.flush().map_err(|ioe| ioe.to_string())?;
                continue;
            }
        };

        if let Some(resp) = handle_rpc_request(workspace_root, &req) {
            writeln!(writer, "{resp}").map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Handle a single JSON-RPC 2.0 MCP request; returns `None` for notifications without an `id`.
#[must_use]
pub fn handle_rpc_request(workspace_root: &Path, req: &Value) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    // Notifications (no `id`) receive no response per JSON-RPC 2.0
    if id.is_none() || method == "notifications/initialized" {
        return None;
    }
    let id_val = id.unwrap_or(Value::Null);

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {
                "tools": { "listChanged": false }
            },
            "serverInfo": {
                "name": "probio-mcp",
                "version": env!("CARGO_PKG_VERSION")
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": mcp_tool_definitions() })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match call_mcp_tool(workspace_root, name, &args) {
                Ok(data) => Ok(json!({
                    "content": [{
                        "type": "text",
                        "text": serde_json::to_string_pretty(&data).unwrap_or_default()
                    }],
                    "structuredContent": data,
                    "isError": false
                })),
                Err(msg) => Ok(json!({
                    "content": [{ "type": "text", "text": msg }],
                    "isError": true
                })),
            }
        }
        other => Err((-32601, format!("method not found: `{other}`"))),
    };

    Some(match result {
        Ok(res) => json!({ "jsonrpc": "2.0", "id": id_val, "result": res }),
        Err((code, message)) => json!({
            "jsonrpc": "2.0",
            "id": id_val,
            "error": { "code": code, "message": message }
        }),
    })
}

fn mcp_tool_definitions() -> Value {
    json!([
        {
            "name": "inspect_schematic",
            "description": "Parse a KiCad schematic (.kicad_sch or .kicad_pro) natively and return components, nets, and Simulation Readiness status. `assumptions` is what the user said about nets, parts and the board in probio.toml (rise times, heat, targets): every analysis uses it unless its arguments say otherwise.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string", "description": "Path to .kicad_sch, .kicad_pro, or project dir inside workspace" }
                },
                "required": ["project"]
            }
        },
        {
            "name": "audit_parameters",
            "description": "Audit all components against Probio's 16-class SPICE parameter & model readiness schema.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" }
                },
                "required": ["project"]
            }
        },
        {
            "name": "run_simulation",
            "description": "Run a real isolated libngspice simulation (op, tran, or ac) with Kirchhoff ammeters, optional overrides, and non-destructive bypass faults. Also checks the board: a verdict, each problem and risk with its evidence and fix, and what could not be checked.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "analysis": { "type": "string", "enum": ["op", "tran", "ac"], "default": "tran" },
                    "stop": { "type": "string", "default": "2m" },
                    "f_start": { "type": "string", "default": "10" },
                    "f_stop": { "type": "string", "default": "1Meg" },
                    "uic": { "type": "boolean", "default": false },
                    "overrides": { "type": "object", "description": "Map of RefDes -> temporary SPICE value (e.g. {\"R1\": \"4.7k\"})" },
                    "bypasses": { "type": "object", "description": "Map of RefDes -> \"OPEN\" | \"SHORT\" non-destructive bypass" },
                    "board": { "type": "boolean", "default": false, "description": "Simulate the board and not only the schematic: with the resistance, inductance and capacitance of its copper between the parts. Needs a .kicad_pcb next to the schematic" },
                    "why": { "type": "array", "items": { "type": "string" }, "description": "Nets whose voltage to explain, part by part back to its source" }
                },
                "required": ["project"]
            }
        },
        {
            "name": "analyze_copper",
            "description": "What the copper of the .kicad_pcb adds between the parts on each net: DC resistance, inductance at fast edges and capacitance to ground, solved from its tracks, zones, vias and layers. Also lists parts that are not routed yet.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "net": { "type": "string", "description": "Only this net" }
                },
                "required": ["project"]
            }
        },
        {
            "name": "analyze_switching",
            "description": "Solve the switching loop of every regulator and half bridge on the .kicad_pcb: inductance of its copper by net, how the capacitors share the current, a verdict with its reason, a target to stay under, and changes to the layout that were solved again to see how much they help. The inductance is computed; ringing is an estimate, given as a range. Without a layout it still gives the target.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "stage": { "type": "string", "description": "Only this stage, such as U1" },
                    "volts": { "type": "number", "exclusiveMinimum": 0, "description": "Voltage it switches, if the name of its supply doesn't say" },
                    "edge_ns": { "type": "number", "exclusiveMinimum": 0, "description": "Time its switch takes, in nanoseconds" },
                    "node_pf": { "type": "number", "exclusiveMinimum": 0, "description": "Capacitance of its switch node, in picofarads" },
                    "fixes": { "type": "boolean", "default": true, "description": "Also try changes to the layout" }
                },
                "required": ["project"]
            }
        },
        {
            "name": "analyze_supply",
            "description": "Judge what each chip sees when it looks into its supply: impedance from 100 kHz up against a target from ripple and current step, with every capacitor at the end of its solved way over the .kicad_pcb and with what is left of it at its DC voltage. Gives a verdict with its reason, the capacitors with their inductance and share of the current, which are spare, and the fewest to add with the result of each. Solves up to 3 chips a call; name part and net for others.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "part": { "type": "string", "description": "Only this chip, such as U1" },
                    "net": { "type": "string", "description": "Only this supply, such as +3V3" },
                    "volts": { "type": "number", "exclusiveMinimum": 0, "description": "Its voltage, if its name doesn't say" },
                    "ripple_percent": { "type": "number", "exclusiveMinimum": 0, "exclusiveMaximum": 100, "default": 5, "description": "How far the supply may move" },
                    "step_ma": { "type": "number", "exclusiveMinimum": 0, "default": 250, "description": "Largest sudden change in the current of the chip" },
                    "up_to_mhz": { "type": "number", "minimum": 1, "maximum": 1000, "default": 50 },
                    "fixes": { "type": "boolean", "default": true, "description": "Also try more capacitors next to the chip" }
                },
                "required": ["project"]
            }
        },
        {
            "name": "analyze_heat",
            "description": "Solve how warm the .kicad_pcb gets: heat of the parts from a simulation (or given in watts) and of the current in tracks, zones and vias, through every copper layer, into still air. Gives a verdict with its reason, each part's board and inside temperature, the warmest tracks, chips whose heat is not known, and what would cool the hottest place (thermal vias, more copper, a wider track), each solved. Off by about 15 % of the warming.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "air_c": { "type": "number", "minimum": -60, "maximum": 150, "description": "Air around the board. 25 if neither this nor the project says so" },
                    "limit_c": { "type": "number", "maximum": 300, "description": "What the inside of the parts may reach. 125 if neither this nor the project says so" },
                    "watts": { "type": "object", "additionalProperties": { "type": "number", "minimum": 0 }, "description": "Heat by part, such as {\"U3\": 1.2}, in place of what the simulation gives" },
                    "stop": { "type": "string", "default": "2m", "description": "How long to simulate" },
                    "fixes": { "type": "boolean", "default": true, "description": "Also try what would cool the hottest place" }
                },
                "required": ["project"]
            }
        },
        {
            "name": "analyze_crosstalk",
            "description": "Say how far edges on neighbouring tracks move a net at its receiving end, solved in time as coupled lines from the real cross-section and route in the .kicad_pcb, with what drives or holds the net (a chip output, or only a resistor). Names the neighbour to blame and where, and gives changes (more distance, slower edges, a capacitor) with what each would leave. Without `net` it finds the worst net; `others` lists the runners-up.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "net": { "type": "string", "description": "The net that is disturbed" },
                    "limit_v": { "type": "number", "exclusiveMinimum": 0, "default": 0.4, "description": "How much it may take. Give less for an analog input" },
                    "rise_s": { "type": "number", "exclusiveMinimum": 0, "default": 1e-9, "description": "Rise time of the neighbours in seconds" },
                    "swing_v": { "type": "number", "exclusiveMinimum": 0, "default": 3.3 }
                },
                "required": ["project"]
            }
        },
        {
            "name": "analyze_pairs",
            "description": "Judge the differential pairs of a board (USB, Ethernet, CAN, LVDS), followed through series resistors: impedance, length match, length, vias, branches and planes against the limits that chip makers publish, and the worst-case eye at the far end solved from the real copper. A verdict of `risky` means outside the guidelines with an open eye. Without `net` it details the pair that is worst off; `pairs` lists all.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "net": { "type": "string", "description": "One half of a pair" },
                    "kind": { "type": "string", "enum": ["usb_high", "usb_full", "ethernet_1000", "ethernet_100", "can", "lvds"], "description": "What `net` carries, if the guess is wrong" }
                },
                "required": ["project"]
            }
        },
        {
            "name": "analyze_emissions",
            "description": "Say the most that the repeating signals of a .kicad_pcb can radiate at 3 m with cables on its connectors, against CISPR 32 or FCC part 15, and which track is to blame: gaps in its plane, no plane, the edge of the board, or layer changes without a way for the return current. Gives fixes with what each would do; try them together by passing `tried`. An upper bound for the ways it counts, and no test: it never shows that a board passes. Switching nodes and crystals are found on the schematic. For other nets give `signals`, or `stop` to simulate first; `unknown` lists nets that sound like clocks.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "standard": { "type": "string", "enum": ["cispr_b", "cispr_a", "fcc_b", "fcc_a"], "description": "cispr_b if neither this nor the project says so" },
                    "signals": { "type": "object", "additionalProperties": { "type": "object", "properties": {
                        "hertz": { "type": "number", "exclusiveMinimum": 0 },
                        "volts": { "type": "number", "exclusiveMinimum": 0 },
                        "edgeS": { "type": "number", "exclusiveMinimum": 0, "description": "Rise time in seconds" }
                    } }, "description": "What is known about nets, such as {\"SCK\": {\"hertz\": 8e6, \"volts\": 3.3, \"edgeS\": 2e-9}}" },
                    "cables": { "type": "array", "items": { "type": "string" }, "description": "Connectors with a cable. All that look like it if not given" },
                    "tried": { "type": "array", "items": { "type": "object" }, "description": "Changes to try, as given under `change` of a fix" },
                    "stop": { "type": "string", "description": "Simulate for so long first, to find the signals" }
                },
                "required": ["project"]
            }
        },
        {
            "name": "analyze_impedance",
            "description": "Solve the characteristic impedance of a net along its tracks from the real cross-section of the .kicad_pcb (or the differential impedance of a pair such as USB_DP and USB_DM), on any layer. Says whether it matters at that length and rise time, where it is off target or has no plane, its delay and loss, and the track width that would be right on each layer. Without `net` it takes the longest pair or net; `nets` lists all that can be asked about.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "net": { "type": "string", "description": "A net, or one half of a pair" },
                    "target_ohm": { "type": "number", "exclusiveMinimum": 0, "description": "If not given, 90 for USB, 100 for other pairs, and none for single nets, which are judged by whether they may ring" },
                    "rise_s": { "type": "number", "exclusiveMinimum": 0, "default": 1e-9, "description": "Rise time of the signal in seconds" }
                },
                "required": ["project"]
            }
        },
        {
            "name": "analyze_inductor",
            "description": "Judge an inductor by its current in a simulation. For a finished one: the saturation current it needs. For one wound on a ferrite core: flux against saturation, core loss for the real waveform (iGSE on the makers' measured losses), winding loss, temperature, turns and air gap. Always lists the smallest cores that do. DC bias, which raises core loss, and high-frequency effects in the winding are not counted.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "part": { "type": "string", "description": "Reference of the inductor. Without it, the hardest worked one" },
                    "saturates_a": { "type": "number", "exclusiveMinimum": 0, "description": "Saturation current from the datasheet of a finished inductor" },
                    "core": { "type": "string", "enum": CORES.map(|c| c.name), "description": "Core it is wound on. Without it, it is a finished inductor" },
                    "material": { "type": "string", "enum": MATERIALS.each_ref().map(|m| m.name), "default": "N97" },
                    "turns": { "type": "integer", "minimum": 1, "maximum": 300, "description": "Without it, the best number is found" },
                    "ohm": { "type": "number", "minimum": 0, "description": "Resistance of the winding. Without it, copper fills the window" },
                    "air_c": { "type": "number", "minimum": -60, "maximum": 150, "default": 25 },
                    "limit_c": { "type": "number", "maximum": 200, "default": 100, "description": "How warm the core may get" },
                    "stop": { "type": "string", "default": "2m", "description": "How long to simulate" }
                },
                "required": ["project"]
            }
        },
        {
            "name": "analyze_yield",
            "description": "Say how many boards miss a limit on a net when resistors, capacitors and inductors vary within their tolerances. Gives the failure odds with a 95 % confidence interval (rare failures are searched for by importance sampling, not extrapolated), the worst case, the share of the spread each part causes, and which tighter tolerances would do. Try a fix by passing `tolerances`. Chips, diodes, transistors and supplies are not varied.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "net": { "type": "string", "description": "Net that is judged" },
                    "measure": { "type": "string", "enum": ["rms", "avg", "vpp", "max", "min"], "default": "rms" },
                    "allow_pct": { "type": "number", "exclusiveMinimum": 0, "description": "How far from the nominal result still passes. 10 if no limit is given" },
                    "low": { "type": "number", "description": "Lowest result that passes, in volts" },
                    "high": { "type": "number", "description": "Highest result that passes, in volts" },
                    "tolerances": { "type": "object", "additionalProperties": { "type": "number", "minimum": 0, "maximum": 90 }, "description": "Other tolerances to try, in percent by reference, such as {\"R1\": 0.1}" },
                    "runs": { "type": "integer", "minimum": 20, "maximum": 2000, "default": 60 },
                    "stop": { "type": "string", "default": "2m", "description": "How long to simulate" }
                },
                "required": ["project", "net"]
            }
        },
        {
            "name": "verify_specs",
            "description": "Execute declarative probio.toml verification specs strictly against real libngspice output.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "spec": { "type": "string", "description": "Optional explicit probio.toml path" },
                    "analysis": { "type": "string", "enum": ["op", "tran", "ac"], "default": "tran", "description": "For specs that do not name their own analysis" },
                    "stop": { "type": "string", "default": "2m" }
                },
                "required": ["project"]
            }
        },
        {
            "name": "propose_kicad_patch",
            "description": "Compute a reviewable lossless KiCad CST contextual diff without writing to disk.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "patches": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "reference": { "type": "string" },
                                "property": { "type": "string", "default": "Value" },
                                "new_value": { "type": "string" }
                            },
                            "required": ["reference", "new_value"]
                        }
                    }
                },
                "required": ["project", "patches"]
            }
        },
        {
            "name": "design_calculator",
            "description": "Offline pure-f64 engineering calculators: rc_filter, voltage_divider, buck_converter, opamp_gain, pcb_trace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["rc_filter", "voltage_divider", "buck_converter", "opamp_gain", "pcb_trace"] },
                    "params": { "type": "object" }
                },
                "required": ["kind"]
            }
        }
    ])
}

fn call_mcp_tool(workspace_root: &Path, name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "inspect_schematic" => {
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required `project` argument".to_string())?;
            let scoped = resolve_scoped_path(workspace_root, proj)?;
            let sch = resolve_sch_path(&scoped)?;
            let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
            let issues = audit_component_parameters(&doc.components);
            let blocking = issues
                .iter()
                .filter(|i| i.severity == ParameterSeverity::RequiredBeforeRun)
                .count();
            let sim_comps: Vec<Value> = doc
                .components
                .iter()
                .filter(|c| {
                    !c.is_power_symbol()
                        && !c.is_pwr_flag()
                        && ComponentClass::classify(c) != ComponentClass::DnpMechanical
                })
                .map(|c| {
                    json!({
                        "reference": c.reference,
                        "uuid": c.uuid,
                        "value": c.value,
                        "lib_id": c.lib_id,
                        "class": format!("{:?}", ComponentClass::classify(c)),
                        "sheet_path": c.sheet_path,
                    })
                })
                .collect();
            let nets: Vec<Value> = doc
                .nets
                .iter()
                .map(|n| json!({ "name": n.name, "is_ground": n.is_ground }))
                .collect();
            Ok(json!({
                "schematic": sch.display().to_string(),
                "component_count": sim_comps.len(),
                "net_count": nets.len(),
                "blocking_issues": blocking,
                "ready": blocking == 0,
                "components": sim_comps,
                "nets": nets,
                "assumptions": crate::assumptions(&sch)?,
            }))
        }
        "audit_parameters" => {
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required `project` argument".to_string())?;
            let scoped = resolve_scoped_path(workspace_root, proj)?;
            let sch = resolve_sch_path(&scoped)?;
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
                "issues": issues,
            }))
        }
        "run_simulation" => {
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required `project` argument".to_string())?;
            let scoped = resolve_scoped_path(workspace_root, proj)?;
            let sch = resolve_sch_path(&scoped)?;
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

            if let Some(ov) = args.get("overrides").and_then(Value::as_object) {
                for (refdes, val_v) in ov {
                    if let Some(val_s) = val_v.as_str() {
                        if let Some(c) = doc
                            .components
                            .iter()
                            .find(|c| c.reference.eq_ignore_ascii_case(refdes))
                        {
                            opts.value_overrides.insert(c.id, val_s.to_string());
                        }
                    }
                }
            }
            if let Some(byp) = args.get("bypasses").and_then(Value::as_object) {
                for (refdes, mode_v) in byp {
                    if let Some(mode_s) = mode_v.as_str() {
                        let mode = match mode_s.to_ascii_uppercase().as_str() {
                            "OPEN" => FaultMode::Open,
                            "SHORT" => FaultMode::Short,
                            _ => FaultMode::Normal,
                        };
                        if mode != FaultMode::Normal {
                            if let Some(c) = doc
                                .components
                                .iter()
                                .find(|c| c.reference.eq_ignore_ascii_case(refdes))
                            {
                                opts.virtual_bench.push(VirtualBenchElement::Fault {
                                    component: ComponentId(c.id.0),
                                    mode,
                                });
                            }
                        }
                    }
                }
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

            let mut trace_rows = Vec::new();
            for tr in &plot.traces {
                if is_internal_trace_name(&tr.name) {
                    continue;
                }
                let ys = match &tr.values {
                    TraceValues::Real(v) => v.clone(),
                    TraceValues::Complex(_) => tr.values.magnitude(),
                };
                if let [value] = ys[..] {
                    // Operating point: a single value, so there is no waveform to measure.
                    trace_rows.push(json!({
                        "name": tr.name,
                        "unit": tr.unit.symbol(),
                        "value": value,
                        "value_formatted": format_engineering(value, tr.unit),
                    }));
                } else if let Ok(m) = measure_waveform(&plot.x, &ys) {
                    trace_rows.push(json!({
                        "name": tr.name,
                        "unit": tr.unit.symbol(),
                        "min": m.min,
                        "max": m.max,
                        "rms": m.rms,
                        "vpp": m.vpp,
                        "min_formatted": format_engineering(m.min, tr.unit),
                        "max_formatted": format_engineering(m.max, tr.unit),
                    }));
                }
            }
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
            Ok(json!({
                "plot_name": plot.plot_name,
                "point_count": plot.x.len(),
                "elapsed_ms": elapsed_ms,
                "traces": trace_rows,
                "soa": soa_rows,
                "verdict": checks.verdict,
                "lint_findings": checks.findings,
                "checks_made": checks.coverage,
                "chip_supplies": checks.supplies,
                "power": checks.power,
                "why": why,
                "chips": chips,
                "devices": ran.devices,
                "parts_not_simulated_as_themselves": gen.model_notes,
            }))
        }
        "analyze_copper" => {
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required `project` argument".to_string())?;
            let sch = resolve_sch_path(&resolve_scoped_path(workspace_root, proj)?)?;
            let doc = load_hierarchical_schematic(&sch).map_err(|e| e.to_string())?;
            let (_, copper) = crate::board_facts(&sch)?;
            let wiring = crate::board::wiring(&sch, &doc, copper.as_ref())?;
            let net = args.get("net").and_then(Value::as_str);
            serde_json::to_value(crate::board::report(&wiring, net)?).map_err(|e| e.to_string())
        }
        "analyze_switching" => {
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required `project` argument".to_string())?;
            let sch = resolve_sch_path(&resolve_scoped_path(workspace_root, proj)?)?;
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
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required `project` argument".to_string())?;
            let sch = resolve_sch_path(&resolve_scoped_path(workspace_root, proj)?)?;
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
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required `project` argument".to_string())?;
            let sch = resolve_sch_path(&resolve_scoped_path(workspace_root, proj)?)?;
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
            crate::board::heat(&sch, &doc, around, watts, stop, fixes)
        }
        "analyze_crosstalk" => {
            let text = |key: &str| args.get(key).and_then(Value::as_str);
            let proj = text("project").ok_or("missing required `project` argument")?;
            let sch = resolve_sch_path(&resolve_scoped_path(workspace_root, proj)?)?;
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
            let proj = text("project").ok_or("missing required `project` argument")?;
            let sch = resolve_sch_path(&resolve_scoped_path(workspace_root, proj)?)?;
            let question = PairQuestion {
                net: text("net").map(String::from),
                kind: text("kind").map(crate::board::pair_kind).transpose()?,
                ..PairQuestion::default()
            };
            let report = crate::board::pairs(&sch, &question)?;
            let mut found = serde_json::to_value(report).map_err(|e| e.to_string())?;
            found["traces"].take();
            Ok(found)
        }
        "analyze_impedance" => {
            let text = |key: &str| args.get(key).and_then(Value::as_str);
            let proj = text("project").ok_or("missing required `project` argument")?;
            let sch = resolve_sch_path(&resolve_scoped_path(workspace_root, proj)?)?;
            let question = ImpedanceQuestion {
                net: text("net").map(String::from),
                target_ohm: args.get("target_ohm").and_then(Value::as_f64),
                edge_s: args.get("rise_s").and_then(Value::as_f64),
                ..ImpedanceQuestion::default()
            };
            let (report, nets) = crate::board::impedance(&sch, &question)?;
            let mut found = serde_json::to_value(report).map_err(|e| e.to_string())?;
            found["map"].take();
            found["nets"] = json!(nets);
            Ok(found)
        }
        "analyze_emissions" => {
            let text = |key: &str| args.get(key).and_then(Value::as_str);
            let proj = text("project").ok_or("missing required `project` argument")?;
            let sch = resolve_sch_path(&resolve_scoped_path(workspace_root, proj)?)?;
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
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required `project` argument".to_string())?;
            let sch = resolve_sch_path(&resolve_scoped_path(workspace_root, proj)?)?;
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
            let proj = text("project").ok_or("missing required `project` argument")?;
            let sch = resolve_sch_path(&resolve_scoped_path(workspace_root, proj)?)?;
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
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required `project` argument".to_string())?;
            let scoped = resolve_scoped_path(workspace_root, proj)?;
            let sch = resolve_sch_path(&scoped)?;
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
        "propose_kicad_patch" => {
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required `project` argument".to_string())?;
            let scoped = resolve_scoped_path(workspace_root, proj)?;
            let sch = resolve_sch_path(&scoped)?;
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
            let num = |k: &str, d: f64| -> f64 {
                params
                    .get(k)
                    .and_then(|v| {
                        v.as_f64().or_else(|| {
                            v.as_str()
                                .and_then(|s| parse_engineering_value(s).ok().map(|p| p.value))
                        })
                    })
                    .unwrap_or(d)
            };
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
