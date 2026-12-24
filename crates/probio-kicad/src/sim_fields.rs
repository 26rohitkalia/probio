//! KiCad's own simulation settings: the `Sim.Device`, `Sim.Type` and `Sim.Params` fields of a symbol,
//! and the SPICE commands written as text on the sheet. Follows what KiCad 10 writes in its own SPICE
//! netlist, which `probio-sim/tests/kicad_reference` holds for comparison.

use probio_core::value::parse_engineering_value;
use serde::{Deserialize, Serialize};

use crate::schematic::SchematicComponent;

/// What KiCad puts in a value field to show the simulation settings instead.
const SHOWS_PARAMS: &str = "${SIM.PARAMS}";

/// `Sim.Params` as key and value pairs, keys in lower case. Values may be quoted and hold spaces.
#[must_use]
pub fn sim_params(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let stop = rest
            .find(|c: char| c == '=' || c.is_whitespace())
            .unwrap_or(rest.len());
        let (key, after) = rest.split_at(stop);
        let Some(after) = after.strip_prefix('=') else {
            rest = after.trim_start();
            continue;
        };
        let (value, after) = after.strip_prefix('"').map_or_else(
            || after.split_at(after.find(char::is_whitespace).unwrap_or(after.len())),
            |quoted| quoted.split_once('"').unwrap_or((quoted, "")),
        );
        out.push((key.to_ascii_lowercase(), value.trim().to_string()));
        rest = after.trim_start();
    }
    out
}

/// A voltage or current source as KiCad describes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceSettings {
    pub dc: Option<String>,
    /// `SIN(0 1 1k)`, `PULSE(…)` and so on, for a source that changes with time.
    pub wave: Option<String>,
    /// Size and phase in an AC analysis.
    pub ac: Option<(String, Option<String>)>,
}

/// The parameters of each source type in the order SPICE wants them, and how many it can't do without.
const WAVES: [(&str, &[&str], usize); 3] = [
    ("SIN", &["dc", "ampl", "f", "td", "theta", "phase"], 3),
    (
        "PULSE",
        &["y1", "y2", "td", "tr", "tf", "tw", "per", "np"],
        2,
    ),
    ("EXP", &["y1", "y2", "td1", "tau1", "td2", "tau2"], 2),
];

/// The source settings of `comp`, if they are in KiCad's format.
#[must_use]
pub fn source_settings(comp: &SchematicComponent) -> Option<SourceSettings> {
    let device = comp.prop("Sim.Device")?.trim().to_ascii_uppercase();
    let params = sim_params(comp.prop("Sim.Params").unwrap_or(""));
    let get = |key: &str| {
        params
            .iter()
            .find(|(k, v)| k == key && !v.is_empty())
            .map(|(_, v)| v.clone())
    };
    if device == "SPICE" {
        // A line of SPICE the user wrote, with the part's own name and pins in front.
        let model = get("model")?;
        return Some(SourceSettings {
            wave: Some(model),
            ..SourceSettings::default()
        });
    }
    if !matches!(device.as_str(), "V" | "I") {
        return None;
    }
    let kind = comp.prop("Sim.Type")?.trim().to_ascii_uppercase();
    let ac = get("ac").map(|size| (size, get("ph")));
    let mut out = SourceSettings {
        dc: get("dc"),
        wave: None,
        ac,
    };
    // An empty kind would match nothing below; a `DC` source may also keep its voltage in the value.
    if let Some((name, keys, needed)) = WAVES.iter().find(|(name, ..)| *name == kind) {
        let given: Vec<Option<String>> = keys.iter().map(|k| get(k)).collect();
        if given.iter().all(Option::is_none) {
            return None;
        }
        let last = given.iter().rposition(Option::is_some).unwrap_or(0);
        let args: Vec<String> = given
            .into_iter()
            .take((last + 1).max(*needed))
            .enumerate()
            .map(|(i, v)| match v {
                Some(v) => v,
                None if *name == "SIN" && i == 2 => "1k".to_string(),
                None => "0".to_string(),
            })
            .collect();
        out.wave = Some(format!("{name}({})", args.join(" ")));
        return Some(out);
    }
    match kind.as_str() {
        "DC" => {
            if out.dc.is_none() && parse_engineering_value(&comp.value).is_ok() {
                out.dc = Some(comp.value.clone());
            }
        }
        "PWL" => out.wave = Some(format!("PWL({})", get("pwl")?)),
        "WHITENOISE" => {
            out.wave = Some(format!("TRNOISE({} {} 0 0 0 0 0)", get("rms")?, get("dt")?));
        }
        "PINKNOISE" => {
            out.wave = Some(format!(
                "TRNOISE(0 {} {} {} 0 0 0)",
                get("dt")?,
                get("slope")?,
                get("rms")?
            ));
        }
        "RANDUNIFORM" | "RANDGAUSSIAN" | "RANDEXP" | "RANDPOISSON" => {
            let (n, a, b) = match kind.as_str() {
                "RANDUNIFORM" => (1, "range", "offset"),
                "RANDGAUSSIAN" => (2, "stddev", "mean"),
                "RANDEXP" => (3, "mean", "offset"),
                _ => (4, "lambda", "offset"),
            };
            let or_zero = |k: &str| get(k).unwrap_or_else(|| "0".to_string());
            out.wave = Some(format!(
                "TRRANDOM({n} {} {} {} {})",
                get("ts")?,
                or_zero("td"),
                or_zero(a),
                or_zero(b)
            ));
        }
        _ => return None,
    }
    (out != SourceSettings::default()).then_some(out)
}

/// How often a `SIN(…)` or `PULSE(…)` repeats, in seconds.
#[must_use]
pub fn wave_period(wave: &str) -> Option<f64> {
    let (name, rest) = wave.split_once('(')?;
    let args: Vec<&str> = rest
        .split(')')
        .next()?
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
        .collect();
    let at = |i: usize| {
        parse_engineering_value(args.get(i)?)
            .ok()
            .map(|p| p.value)
            .filter(|v| *v > 0.0)
    };
    let name = name.trim().to_ascii_uppercase();
    if name.ends_with("SIN") {
        at(2).map(|f| 1.0 / f)
    } else if name.ends_with("PULSE") {
        at(6)
    } else {
        None
    }
}

/// The waveform of a source, whether KiCad keeps it in `Sim.Params` or in the value.
#[must_use]
pub fn source_wave(comp: &SchematicComponent) -> Option<String> {
    if let Some(s) = source_settings(comp) {
        return s.wave;
    }
    let up = comp.value.to_ascii_uppercase();
    ["PULSE", "SIN", "PWL", "EXP", "SFFM", "AM("]
        .iter()
        .filter_map(|w| up.find(w))
        .min()
        .map(|at| comp.value[at..].to_string())
}

/// `Sim.Params` key that holds the value of a simple part.
fn value_key(comp: &SchematicComponent) -> Option<&'static str> {
    match comp
        .prop("Sim.Device")?
        .trim()
        .to_ascii_uppercase()
        .as_str()
    {
        "R" => Some("r"),
        "C" => Some("c"),
        "L" => Some("l"),
        "V" | "I" if comp.prop("Sim.Type").is_some_and(|t| t.trim() == "DC") => Some("dc"),
        _ => None,
    }
}

/// The value KiCad simulates for a part whose value is in `Sim.Params`, such as `r=2k2`.
#[must_use]
pub fn value_in_params(comp: &SchematicComponent) -> Option<String> {
    let key = value_key(comp)?;
    sim_params(comp.prop("Sim.Params")?)
        .into_iter()
        .find(|(k, v)| k == key && !v.is_empty())
        .map(|(_, v)| v)
}

/// What to draw for a value that only says `${SIM.PARAMS}`.
#[must_use]
pub fn shown_value(comp: &SchematicComponent) -> Option<String> {
    if !comp.value.eq_ignore_ascii_case(SHOWS_PARAMS) {
        return None;
    }
    if let Some(v) = value_in_params(comp) {
        return Some(v);
    }
    let s = source_settings(comp)?;
    s.wave.or(s.dc)
}

/// Settings to write to `Sim.Params` so that KiCad simulates `value`, for a part that keeps its value
/// there. `None` if changing the value field is enough.
#[must_use]
pub fn params_with_value(comp: &SchematicComponent, value: &str) -> Option<String> {
    let old = sim_params(comp.prop("Sim.Params")?);
    let mut new: Vec<(String, String)> = Vec::new();
    if value_in_params(comp).is_some() {
        new.push((value_key(comp)?.to_string(), value.trim().to_string()));
    } else {
        let kind = comp.prop("Sim.Type")?.trim().to_ascii_uppercase();
        source_settings(comp)?;
        let (name, inner) = value.trim().split_once('(')?;
        if !name.trim().eq_ignore_ascii_case(&kind) {
            return None;
        }
        let inner = inner.trim_end().trim_end_matches(')').trim();
        if kind == "PWL" {
            new.push(("pwl".to_string(), inner.to_string()));
        } else {
            let (_, keys, _) = WAVES.iter().find(|(n, ..)| *n == kind)?;
            for (k, v) in keys.iter().zip(inner.split_whitespace()) {
                new.push(((*k).to_string(), v.to_string()));
            }
        }
    }
    let owned: Vec<&str> = WAVES
        .iter()
        .find(|(n, ..)| comp.prop("Sim.Type").is_some_and(|t| t.trim() == *n))
        .map_or_else(Vec::new, |(_, keys, _)| keys.to_vec());
    for (k, v) in old {
        if !new.iter().any(|(n, _)| *n == k) && !owned.contains(&k.as_str()) {
            new.push((k, v));
        }
    }
    let text: Vec<String> = new
        .into_iter()
        .map(|(k, v)| {
            if v.contains(char::is_whitespace) || v.is_empty() {
                format!("{k}=\"{v}\"")
            } else {
                format!("{k}={v}")
            }
        })
        .collect();
    Some(text.join(" "))
}

/// `.model` card for a transistor or diode described by its `Sim.Params`, as KiCad writes it. `None` if
/// the part names a model instead, or gives no parameters.
#[must_use]
pub fn model_from_params(comp: &SchematicComponent, name: &str) -> Option<String> {
    /// Ratings Probio reads from the same field. They are not SPICE parameters.
    const RATINGS: [&str; 6] = ["esr", "dcr", "rser", "vmax", "imax", "pmax"];
    if comp
        .prop("Sim.Library")
        .is_some_and(|l| !l.trim().is_empty())
    {
        return None;
    }
    let params: Vec<(String, String)> = sim_params(comp.prop("Sim.Params")?)
        .into_iter()
        .filter(|(k, _)| !RATINGS.contains(&k.as_str()))
        .collect();
    if params.is_empty() {
        return None;
    }
    let device = comp.prop("Sim.Device")?.trim().to_ascii_uppercase();
    let kind = comp
        .prop("Sim.Type")
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let head = match (device.as_str(), kind.as_str()) {
        ("D", _) => "D(".to_string(),
        ("NJFET", "" | "SHICHMANHODGES") => "NJF(".to_string(),
        ("PJFET", "" | "SHICHMANHODGES") => "PJF(".to_string(),
        ("NMOS", "VDMOS") => "VDMOS NCHAN (".to_string(),
        ("PMOS", "VDMOS") => "VDMOS PCHAN (".to_string(),
        ("NPN" | "PNP", "" | "GUMMELPOON") | ("NMOS" | "PMOS", "" | "MOS1") => {
            format!("{device}(")
        }
        ("NMOS" | "PMOS", "MOS2" | "MOS3" | "MOS6" | "MOS9") => {
            format!("{device}(level={} ", &kind[3..])
        }
        _ => return None,
    };
    let list: Vec<String> = params.iter().map(|(k, v)| format!("{k}={v}")).collect();
    Some(format!(".model {name} {head}{})", list.join(" ")))
}

/// The analysis a schematic asks for with a line such as `.tran 1u 10m`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SheetAnalysis {
    Tran { stop_s: f64 },
    Ac { start_hz: f64, stop_hz: f64 },
    Op,
}

fn parse_analysis(line: &str) -> Option<SheetAnalysis> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let num = |i: usize| {
        parse_engineering_value(words.get(i)?)
            .ok()
            .map(|p| p.value)
            .filter(|v| v.is_finite() && *v > 0.0)
    };
    match words.first()?.to_ascii_lowercase().as_str() {
        ".tran" => num(2).map(|stop_s| SheetAnalysis::Tran { stop_s }),
        ".ac" => {
            let (start_hz, stop_hz) = (num(3)?, num(4)?);
            (stop_hz > start_hz).then_some(SheetAnalysis::Ac { start_hz, stop_hz })
        }
        ".op" => Some(SheetAnalysis::Op),
        _ => None,
    }
}

/// Sort the lines of a text on the sheet into statements for the netlist and the analysis to run.
/// Ordinary notes give neither.
#[must_use]
pub fn read_sheet_text(text: &str) -> (Vec<String>, Option<SheetAnalysis>) {
    const STATEMENTS: [&str; 10] = [
        ".model", ".subckt", ".param", ".include", ".lib", ".ic", ".options", ".option", ".func",
        ".nodeset",
    ];
    let mut keep: Vec<String> = Vec::new();
    let mut analysis = None;
    let mut in_subckt = false;
    let mut kept_last = false;
    for line in text.lines().map(str::trim) {
        let first = line
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let keep_it = in_subckt
            || STATEMENTS.contains(&first.as_str())
            || (kept_last && line.starts_with('+'))
            || is_coupling(line);
        if first == ".subckt" {
            in_subckt = true;
        } else if first == ".ends" {
            in_subckt = false;
        }
        if keep_it {
            keep.push(line.to_string());
        } else if analysis.is_none() {
            analysis = parse_analysis(line);
        }
        kept_last = keep_it;
    }
    let statements = if keep.is_empty() {
        Vec::new()
    } else {
        vec![keep.join("\n")]
    };
    (statements, analysis)
}

/// `K1 L1 L2 0.98`, which couples two inductors into a transformer.
fn is_coupling(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    let numbered = |w: &str, c: char| {
        w.to_ascii_uppercase().starts_with(c) && w.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
    };
    words.len() >= 4
        && numbered(words[0], 'K')
        && words[1..words.len() - 1].iter().all(|w| numbered(w, 'L'))
        && words[words.len() - 1]
            .parse::<f64>()
            .is_ok_and(|k| (-1.0..=1.0).contains(&k))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters_may_be_quoted() {
        let p = sim_params("y1=0 pwl=\"0 0 1u 5\" bad type=\"V\" model=\"am(1 0)\" lib=\"\"");
        assert_eq!(p[1], ("pwl".to_string(), "0 0 1u 5".to_string()));
        assert_eq!(p[3].1, "am(1 0)");
        assert_eq!(p.len(), 5);
    }

    #[test]
    fn sheet_text_is_sorted_into_statements_and_an_analysis() {
        let (s, a) = read_sheet_text(".param VX=3\n.tran 1u 10m\n.model X D(\n+ is=1n)");
        assert_eq!(s, [".param VX=3\n.model X D(\n+ is=1n)"]);
        assert_eq!(a, Some(SheetAnalysis::Tran { stop_s: 0.01 }));
        let (s, a) = read_sheet_text("*.ac dec 10 1 1Meg");
        assert!(s.is_empty() && a.is_none(), "a commented command is a note");
        let (_, a) = read_sheet_text(".ac dec 10 1 1Meg");
        assert_eq!(
            a,
            Some(SheetAnalysis::Ac {
                start_hz: 1.0,
                stop_hz: 1e6
            })
        );
        assert_eq!(read_sheet_text("K1 L1 L2 0.98").0.len(), 1);
        assert!(read_sheet_text("Keep Leads Long 1").0.is_empty());
    }

    #[test]
    fn period_of_a_wave() {
        assert_eq!(wave_period("SIN(0 1 1k)"), Some(1e-3));
        let period = wave_period("PULSE(0 5 0 1n 1n 5u 2)").unwrap();
        assert!((period - 2.0).abs() < 1e-9);
        assert_eq!(wave_period("PWL(0 0 1 1)"), None);
    }
}
