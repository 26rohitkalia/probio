//! The tools that a client is told about.

use probio_sim::magnetics::{CORES, MATERIALS};
use serde_json::{json, Value};

use super::schema::close;

/// The names a person sees, and all the tools there are.
const TITLES: [(&str, &str); 18] = [
    ("review_design", "Design Review"),
    ("inspect_schematic", "Inspect Schematic"),
    ("audit_parameters", "Audit Parameters"),
    ("run_simulation", "Simulate and Check"),
    ("analyze_copper", "Board Copper"),
    ("analyze_switching", "Switching Loops"),
    ("analyze_supply", "Supply Impedance"),
    ("analyze_heat", "Board Temperature"),
    ("analyze_crosstalk", "Crosstalk"),
    ("analyze_pairs", "Differential Pairs"),
    ("analyze_emissions", "Radiated Emissions"),
    ("analyze_impedance", "Track Impedance"),
    ("analyze_inductor", "Magnetic Core"),
    ("analyze_yield", "Monte Carlo"),
    ("verify_specs", "Verify Limits"),
    ("check_model_library", "Check a Model Library"),
    ("propose_kicad_patch", "Propose a Change to KiCad"),
    ("design_calculator", "Design Calculator"),
];

pub(super) fn definitions() -> Value {
    let mut all = list();
    for tool in all.as_array_mut().into_iter().flatten() {
        let title = TITLES.iter().find(|(name, _)| tool["name"] == *name);
        tool["title"] = json!(title.map(|(_, title)| title));
        tool["annotations"] = json!({
            "readOnlyHint": true, "destructiveHint": false,
            "idempotentHint": true, "openWorldHint": false,
        });
        close(&mut tool["inputSchema"]);
    }
    all
}

fn list() -> Value {
    let project = json!({ "type": "string", "description": "A .kicad_sch, a .kicad_pro or their folder, inside the workspace. Not needed if there is only one" });
    json!([
        {
            "name": "review_design",
            "description": "Start here to review a whole design. Simulates it, checks it, and evaluates the .kicad_pcb next to it with every layout tool: pairs, crosstalk, emissions, temperature, switching loops and chip supplies. `found` lists problems, risks and undetermined items, most severe first, each with its reason, the action and the tool with the details and solved fixes. `accepted` lists findings the project accepts, with the reason. `fine` lists what passed, `left_out` what was not evaluated. Takes some seconds.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": project.clone(),
                    "stop": { "type": "string", "default": "2m", "description": "How long to simulate, such as 2m for 2 ms" }
                }
            }
        },
        {
            "name": "inspect_schematic",
            "description": "Parse a KiCad schematic (.kicad_sch or .kicad_pro) natively and return its parts, every net with the pins on it (`U1.3 SCK`), and whether it can be simulated. `assumptions` holds the user's facts about nets, parts and the board in probio.toml (rise times, heat, targets): every analysis uses it unless its arguments say otherwise.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": project.clone(),
                    "part": { "type": "string", "description": "Only this part and the nets on it" },
                    "net": { "type": "string", "description": "Only this net and the parts on it" },
                    "matching": { "type": "string", "description": "Only nets with this in their name, and parts with it in their reference or value. For large designs, where `cut_short` says that not all are shown" }
                }
            }
        },
        {
            "name": "audit_parameters",
            "description": "List the values, ratings and models that parts lack: what stops a simulation, what tolerance and stress analyses need, and optional parasitics. Parts that lack the same are listed together.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": project.clone()
                }
            }
        },
        {
            "name": "run_simulation",
            "description": "Simulate the schematic in ngspice (op, tran or ac) and check the design: a verdict, each problem and risk with its evidence and fix, what could not be checked, where the power goes, and the parts under most stress. Try other values or opened and shorted parts without changing the project. Gives the range of each net; name nets in `nets` for all of them that matter and their waveforms.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": project.clone(),
                    "analysis": { "type": "string", "enum": ["op", "tran", "ac", "loop"], "default": "tran", "description": "`loop` gives the phase margin of `part`, or of every step-down converter, and nothing else" },
                    "part": { "type": "string", "description": "For `loop`: a converter or op-amp" },
                    "load_amps": { "type": "number", "description": "For `loop`: load of the converter, default half of its rated current" },
                    "stop": { "type": "string", "default": "2m" },
                    "f_start": { "type": "string", "default": "10" },
                    "f_stop": { "type": "string", "default": "1Meg" },
                    "uic": { "type": "boolean", "default": false },
                    "nets": { "type": "array", "items": { "type": "string" }, "description": "Only these nets, and currents by part such as I(R1)" },
                    "points": { "type": "integer", "minimum": 2, "maximum": 500, "description": "Also give the waveforms of `nets`, with this many points" },
                    "overrides": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Other values to try by reference, such as {\"R1\": \"4.7k\"}" },
                    "bypasses": { "type": "object", "additionalProperties": { "type": "string", "enum": ["OPEN", "SHORT"] }, "description": "Map of RefDes -> \"OPEN\" | \"SHORT\" non-destructive bypass" },
                    "board": { "type": "boolean", "default": false, "description": "Simulate the board and not only the schematic: with the resistance, inductance and capacitance of its copper between the parts. Needs a .kicad_pcb next to the schematic" },
                    "why": { "type": "array", "items": { "type": "string" }, "description": "Nets whose voltage to explain, part by part back to its source" }
                }
            }
        },
        {
            "name": "analyze_copper",
            "description": "What the copper of the .kicad_pcb adds between the parts on each net: DC resistance, inductance at fast edges and capacitance to ground, solved from its tracks, zones, vias and layers. Also lists parts that are not routed yet. Without `net` it gives the worst place of each net.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": project.clone(),
                    "net": { "type": "string", "description": "Only this net" }
                }
            }
        },
        {
            "name": "analyze_switching",
            "description": "Solve the switching loop of every regulator and half bridge on the .kicad_pcb: inductance of its copper by net, how the capacitors share the current, a verdict with its reason, a target to stay under, and changes to the layout that were solved again to see how much they help. The inductance is computed; ringing is an estimate, given as a range. Without a layout it still gives the target. The first fix comes with `side_effects`: what it makes worse elsewhere.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": project.clone(),
                    "stage": { "type": "string", "description": "Only this stage, such as U1" },
                    "volts": { "type": "number", "exclusiveMinimum": 0, "description": "Voltage it switches, if not in the name of its supply" },
                    "edge_ns": { "type": "number", "exclusiveMinimum": 0, "description": "Switching time, in nanoseconds" },
                    "node_pf": { "type": "number", "exclusiveMinimum": 0, "description": "Capacitance of its switch node, in picofarads" },
                    "fixes": { "type": "boolean", "default": true, "description": "Also try changes to the layout" }
                }
            }
        },
        {
            "name": "analyze_supply",
            "description": "Evaluate the supply impedance at each chip: from 100 kHz up against a target from ripple and current step, with every capacitor at the end of its solved route on the .kicad_pcb and at its effective value under DC bias. Gives a verdict with its reason, the capacitors with their inductance and share of the current, which are spare, and the fewest to add with the result of each. Solves up to 3 chips a call; name part and net for others. The first fix comes with `side_effects`: what it makes worse elsewhere.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": project.clone(),
                    "part": { "type": "string", "description": "Only this chip, such as U1" },
                    "net": { "type": "string", "description": "Only this supply, such as +3V3" },
                    "volts": { "type": "number", "exclusiveMinimum": 0, "description": "Its voltage, if not in its name" },
                    "ripple_percent": { "type": "number", "exclusiveMinimum": 0, "exclusiveMaximum": 100, "default": 5, "description": "Permitted deviation of the supply" },
                    "step_ma": { "type": "number", "exclusiveMinimum": 0, "default": 250, "description": "Largest sudden change in the current of the chip" },
                    "up_to_mhz": { "type": "number", "minimum": 1, "maximum": 1000, "default": 50 },
                    "fixes": { "type": "boolean", "default": true, "description": "Also try more capacitors next to the chip" }
                }
            }
        },
        {
            "name": "analyze_heat",
            "description": "Solve how warm the .kicad_pcb gets: heat of the parts from a simulation (or given in watts) and of the current in tracks, zones and vias, through every copper layer, into still air. Gives a verdict with its reason, each part's board and inside temperature, the warmest tracks, chips whose heat is not known, and what would cool the hottest place (thermal vias, more copper, a wider track), each solved. `over_time` has when limits are reached from cold and, with `pulse_s` and `period_s`, how warm a pulsed load gets. Off by about 15 % of the warming. The first fix comes with `side_effects`: what it makes worse elsewhere.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": project.clone(),
                    "air_c": { "type": "number", "minimum": -60, "maximum": 150, "description": "Air around the board. Default 25, or the value in the project" },
                    "limit_c": { "type": "number", "maximum": 300, "description": "What the inside of the parts may reach. Default 125, or the value in the project" },
                    "watts": { "type": "object", "additionalProperties": { "type": "number", "minimum": 0 }, "description": "Heat by part, such as {\"U3\": 1.2}, in place of what the simulation gives" },
                    "stop": { "type": "string", "default": "2m", "description": "How long to simulate" },
                    "pulse_s": { "type": "number", "minimum": 0.001, "description": "Seconds that all heat stays on. Without it, always" },
                    "period_s": { "type": "number", "minimum": 0.001, "description": "Seconds from one pulse to the next. Without it, there is one pulse" },
                    "fixes": { "type": "boolean", "default": true, "description": "Also try what would cool the hottest place" }
                }
            }
        },
        {
            "name": "analyze_crosstalk",
            "description": "Solve the voltage that edges on neighbouring tracks couple into a net at its receiving end, solved in time as coupled lines from the real cross-section and route in the .kicad_pcb, with what drives or holds the net (a chip output, or only a resistor). Names the dominant neighbour and the location, and gives changes (more distance, slower edges, a capacitor) with what each would leave. Without `net` it finds the worst net; `others` lists the runners-up. The first fix comes with `side_effects`: what it makes worse elsewhere.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": project.clone(),
                    "net": { "type": "string", "description": "The net that is disturbed" },
                    "limit_v": { "type": "number", "exclusiveMinimum": 0, "default": 0.4, "description": "Permitted disturbance. Give less for an analog input" },
                    "rise_s": { "type": "number", "exclusiveMinimum": 0, "default": 1e-9, "description": "Rise time of the neighbours in seconds" },
                    "swing_v": { "type": "number", "exclusiveMinimum": 0, "default": 3.3 }
                }
            }
        },
        {
            "name": "analyze_pairs",
            "description": "Evaluate the differential pairs of a board (USB, Ethernet, CAN, LVDS), followed through series resistors: impedance, length match, length, vias, branches and planes against the limits that chip makers publish, and the worst-case eye at the far end solved from the real copper. A verdict of `risky` means outside the guidelines with an open eye. Without `net` it details the most critical pair; `pairs` lists all. The first fix comes with `side_effects`: what it makes worse elsewhere.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": project.clone(),
                    "net": { "type": "string", "description": "One half of a pair" },
                    "kind": { "type": "string", "enum": ["usb_high", "usb_full", "ethernet_1000", "ethernet_100", "can", "lvds", "usb_super", "pcie", "sata", "hdmi", "display_port", "mipi"], "description": "Interface of `net`, if detected incorrectly" },
                    "in_3d": { "type": "boolean", "default": false, "description": "Solve the vias of `net` in 3D with the planes, openings and ground vias around them, instead of as round vias. Takes some seconds for each. `vias[].window` has the loss through each, or why it could not be solved" }
                }
            }
        },
        {
            "name": "analyze_emissions",
            "description": "Bound the radiation of the repeating signals of a .kicad_pcb at 3 m with cables on its connectors, against CISPR 32 or FCC part 15, and the tracks that cause it: gaps in its plane, no plane, the edge of the board, or layer changes without a way for the return current. Gives fixes with what each would do; try them together by passing `tried`. An upper bound for the ways it counts, and no test: it never shows that a board passes. Switching nodes and crystals are found on the schematic. For other nets give `signals`, or `stop` to simulate first; `unknown` lists nets that sound like clocks. The first fix comes with `side_effects`: what it makes worse elsewhere.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": project.clone(),
                    "standard": { "type": "string", "enum": ["cispr_b", "cispr_a", "fcc_b", "fcc_a"], "description": "Default cispr_b, or the value in the project" },
                    "signals": { "type": "object", "additionalProperties": { "type": "object", "properties": {
                        "hertz": { "type": "number", "exclusiveMinimum": 0 },
                        "volts": { "type": "number", "exclusiveMinimum": 0 },
                        "edgeS": { "type": "number", "exclusiveMinimum": 0, "description": "Rise time in seconds" }
                    } }, "description": "Facts about nets, such as {\"SCK\": {\"hertz\": 8e6, \"volts\": 3.3, \"edgeS\": 2e-9}}" },
                    "cables": { "type": "array", "items": { "type": "string" }, "description": "Connectors with a cable. Detected if not given" },
                    "tried": { "type": "array", "items": { "type": "object" }, "description": "Changes to try, as given under `change` of a fix" },
                    "stop": { "type": "string", "description": "Simulate for so long first, to find the signals" }
                }
            }
        },
        {
            "name": "analyze_impedance",
            "description": "Solve the characteristic impedance of a net along its tracks from the real cross-section of the .kicad_pcb (or the differential impedance of a pair such as USB_DP and USB_DM), on any layer. Says whether it matters at that length and rise time, where it is off target or has no plane, its delay and loss, and the track width that would be right on each layer. Without `net` it takes the longest pair or net; `nets` lists all that can be asked about. The first fix comes with `side_effects`: what it makes worse elsewhere.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": project.clone(),
                    "net": { "type": "string", "description": "A net, or one half of a pair" },
                    "target_ohm": { "type": "number", "exclusiveMinimum": 0, "description": "If not given, what the net class of the project states in its name, else 90 for USB, 100 for other pairs, and none for single nets, which are evaluated for reflections" },
                    "rise_s": { "type": "number", "exclusiveMinimum": 0, "default": 1e-9, "description": "Rise time of the signal in seconds" },
                    "waveform": { "type": "boolean", "default": false, "description": "Also solve the edges at each receiver of a single net in three corners: overshoot, ringback between the thresholds and delay. The driver comes from the IBIS file set for its part in probio.toml (`ibis_file`), with `driven_by` and `driver_model` for the net. Without a file there is no verdict" },
                    "series_ohm": { "type": "number", "minimum": 0, "maximum": 10000, "description": "Resistor to try next to the driver, for `waveform`" },
                    "in_3d": { "type": "boolean", "default": false, "description": "For `waveform`: solve the vias of the net in 3D, some seconds for each" },
                    "memory": { "type": "boolean", "default": false, "description": "Also compare the delays of all nets between a controller and its memory, by lane: data against strobe, strobes and addresses against clock, track to add for a match, and for DDR3 and DDR4 what is left of a bit when data are written. `net` selects the memory, else the first. Set memory_kind, memory_rate (MT/s), odt_ohms and strobe_error_seconds of the memory and ibis_file of both parts in probio.toml. Not validated, so no verdict" }
                }
            }
        },
        {
            "name": "analyze_inductor",
            "description": "Evaluate an inductor by its current in a simulation. For a finished one: the saturation current it needs. For one wound on a ferrite core: flux against saturation, core loss for the real waveform (iGSE on the makers' measured losses), winding loss, temperature, turns and air gap. Always lists the smallest suitable cores. DC bias, which raises core loss, and high-frequency effects in the winding are not counted.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": project.clone(),
                    "part": { "type": "string", "description": "Reference of the inductor. Without it, the hardest worked one" },
                    "saturates_a": { "type": "number", "exclusiveMinimum": 0, "description": "Saturation current from the datasheet of a finished inductor" },
                    "core": { "type": "string", "enum": CORES.map(|c| c.name), "description": "Core it is wound on. Without it, it is a finished inductor" },
                    "material": { "type": "string", "enum": MATERIALS.each_ref().map(|m| m.name), "default": "N97" },
                    "turns": { "type": "integer", "minimum": 1, "maximum": 300, "description": "Without it, the best number is found" },
                    "ohm": { "type": "number", "minimum": 0, "description": "Resistance of the winding. Without it, copper fills the window" },
                    "air_c": { "type": "number", "minimum": -60, "maximum": 150, "default": 25 },
                    "limit_c": { "type": "number", "maximum": 200, "default": 100, "description": "Highest permitted core temperature" },
                    "stop": { "type": "string", "default": "2m", "description": "How long to simulate" }
                }
            }
        },
        {
            "name": "analyze_yield",
            "description": "Compute how many boards miss a limit on a net when resistors, capacitors and inductors vary within their tolerances. Gives the failure odds with a 95 % confidence interval (rare failures are searched for by importance sampling, not extrapolated), the worst case, the share of the spread each part causes, and which tighter tolerances suffice. Try a fix by passing `tolerances`. Chips, diodes, transistors and supplies are not varied.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": project.clone(),
                    "net": { "type": "string", "description": "Net that is evaluated" },
                    "measure": { "type": "string", "enum": ["rms", "avg", "vpp", "max", "min"], "default": "rms" },
                    "allow_pct": { "type": "number", "exclusiveMinimum": 0, "description": "Permitted deviation from the nominal result. 10 if no limit is given" },
                    "low": { "type": "number", "description": "Lowest result that passes, in volts" },
                    "high": { "type": "number", "description": "Highest result that passes, in volts" },
                    "tolerances": { "type": "object", "additionalProperties": { "type": "number", "minimum": 0, "maximum": 90 }, "description": "Other tolerances to try, in percent by reference, such as {\"R1\": 0.1}" },
                    "runs": { "type": "integer", "minimum": 20, "maximum": 2000, "default": 60 },
                    "stop": { "type": "string", "default": "2m", "description": "How long to simulate" }
                },
                "required": ["net"]
            }
        },
        {
            "name": "verify_specs",
            "description": "Execute declarative probio.toml verification specs strictly against real libngspice output.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": project.clone(),
                    "spec": { "type": "string", "description": "Optional explicit probio.toml path" },
                    "analysis": { "type": "string", "enum": ["op", "tran", "ac"], "default": "tran", "description": "For specs that do not name their own analysis" },
                    "stop": { "type": "string", "default": "2m" }
                }
            }
        },
        {
            "name": "check_model_library",
            "description": "List the parts of a SPICE model library (.lib, .sub, .mod, .cir) with the names and order of their pins and the remarks beside them, and try each in ngspice. `problem` says why a part can't be simulated, with its line. `ignored` lists model parameters without effect. To use a part, set Sim.Library, Sim.Name, Sim.Device (SUBCKT) and Sim.Pins (symbol pin = model pin, such as `1=OUT 2=IN-`) with propose_kicad_patch.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "library": { "type": "string", "description": "Path of the library, inside the workspace" },
                    "part": { "type": "string", "description": "Only this part" }
                },
                "required": ["library"]
            }
        },
        {
            "name": "propose_kicad_patch",
            "description": "Compute a reviewable lossless KiCad CST contextual diff without writing to disk.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": project.clone(),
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
                "required": ["patches"]
            }
        },
        {
            "name": "design_calculator",
            "description": "Calculate a circuit from its requirements, with standard values: rc_filter (two of target_fc_hz, r_ohm, c_farad), voltage_divider (v_in, v_out), buck_converter (v_in, v_out, i_out), opamp_gain (target_gain), pcb_trace (current_a). Numbers may have units, such as \"10k\".",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["rc_filter", "voltage_divider", "buck_converter", "opamp_gain", "pcb_trace"] },
                    "params": { "type": "object", "properties": {
                        "target_fc_hz": { "type": "number" }, "r_ohm": { "type": "number" }, "c_farad": { "type": "number" },
                        "v_in": { "type": "number" }, "v_out": { "type": "number" },
                        "r_total": { "type": "number", "default": 20000 },
                        "i_out": { "type": "number" }, "f_sw_hz": { "type": "number", "default": 500_000 },
                        "ripple_ratio": { "type": "number", "default": 0.3 }, "v_ripple": { "type": "number", "default": 0.02 },
                        "target_gain": { "type": "number" }, "inverting": { "type": "boolean", "default": false },
                        "r_in": { "type": "number", "default": 10000 },
                        "current_a": { "type": "number" }, "temp_rise_c": { "type": "number", "default": 10 },
                        "copper_oz": { "type": "number", "default": 1 }, "external": { "type": "boolean", "default": true },
                        "series": { "type": "string", "enum": ["E12", "E24", "E96"], "default": "E24" }
                    } }
                },
                "required": ["kind", "params"]
            }
        }
    ])
}
