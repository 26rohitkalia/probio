//! One file that shows a result to anyone with a browser: the schematic to look around in, its
//! waveforms, what the checks found and the limits. It uses the same views as the app.

use probio_core::signal::PlotData;
use probio_kicad::{SchematicDocument, SpecAssertion};
use probio_sim::{BoardReport, SpecResult, ValueChange};
use serde::Serialize;
use serde_json::{json, Value};

macro_rules! ui_files {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("../../../apps/probio-desktop/ui/", $name)))),*]
    };
}

/// Everything `share_view.js` imports, and what those import.
const MODULES: &[(&str, &str)] = ui_files![
    "share_view.js",
    "board_canvas.js",
    "ruler.js",
    "canvas_type.js",
    "checks.js",
    "design_map.js",
    "fix_effects.js",
    "frame.js",
    "instrument_kit.js",
    "interaction.js",
    "label_layout.js",
    "limits.js",
    "power_tree.js",
    "schematic_canvas.js",
    "scope_canvas.js",
    "scope_overview.js",
    "waveform_envelope.js",
];
const STYLE: &str = include_str!("../../../apps/probio-desktop/ui/tokens.css");
const PAGE: &str = include_str!("../../../apps/probio-desktop/ui/share.html");
const COMPAT: &str = include_str!("../../../apps/probio-desktop/ui/compat.js");

/// Peaks and dips are kept in this many slices of the run.
const SLICES: usize = 1200;
/// Traces whose peaks and dips decide which samples are kept.
const WATCHED: usize = 12;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Shared {
    pub title: String,
    /// Milliseconds since 1970.
    pub made: u64,
    /// The checks as `BoardReport` has them: `verdict`, `findings`, `coverage` and `power`.
    pub checks: Value,
    pub limits: Vec<(SpecAssertion, Option<SpecResult>)>,
    /// Signals to show first.
    pub probes: Vec<String>,
    /// Values tried in the app that KiCad doesn't have.
    pub changes: Vec<ValueChange>,
    /// Parts that are not simulated as themselves, a line each.
    pub stand_ins: Vec<String>,
    pub notes: String,
}

/// What the page needs of a report.
#[must_use]
pub fn checks_of(report: &BoardReport) -> Value {
    json!({
        "verdict": report.verdict, "findings": report.findings,
        "coverage": report.coverage, "power": report.power,
    })
}

/// Nets the simulator adds for its own use.
#[must_use]
pub fn is_internal_trace_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    [
        "am_", "int_", "pcb_", "mcu_v_", "mcu_vr_", "mcu_g_", "mcu_gr_", "v_mcu_",
    ]
    .iter()
    .any(|p| low.starts_with(p))
}

/// The samples to keep: the first, the last, and in each slice where a watched trace is highest and
/// lowest.
fn kept(series: &[&[f64]], n: usize) -> Vec<usize> {
    if n <= SLICES * 2 {
        return (0..n).collect();
    }
    let mut keep = vec![0, n - 1];
    for s in 0..SLICES {
        let (from, to) = (s * n / SLICES, (s + 1) * n / SLICES);
        keep.push(from);
        for ys in series {
            let mut ends = (from, from);
            for i in from..to.min(ys.len()) {
                if ys[i] < ys[ends.0] {
                    ends.0 = i;
                }
                if ys[i] > ys[ends.1] {
                    ends.1 = i;
                }
            }
            keep.extend([ends.0, ends.1]);
        }
    }
    keep.sort_unstable();
    keep.dedup();
    keep
}

/// Numbers with as many digits as anyone can see, which halves the file.
fn rounded(v: f64, digits: i32) -> f64 {
    if v == 0.0 || !v.is_finite() {
        return 0.0;
    }
    #[allow(clippy::cast_possible_truncation)]
    let scale = 10_f64.powi(digits - 1 - v.abs().log10().floor() as i32);
    if scale.is_finite() && scale > 0.0 {
        (v * scale).round() / scale
    } else {
        v
    }
}

fn waveforms(doc: &SchematicDocument, plot: &PlotData, probes: &[String]) -> Value {
    let named = |name: &str| {
        let is = |n: &String| n.eq_ignore_ascii_case(name);
        probes.iter().any(is) || doc.nets.iter().any(|n| is(&n.name))
    };
    let shown: Vec<_> = plot
        .traces
        .iter()
        // Voltages inside a model mean nothing to anyone else.
        .filter(|t| !is_internal_trace_name(&t.name) && named(&t.name))
        .collect();
    let ys: Vec<Vec<f64>> = shown
        .iter()
        .map(|t| {
            if plot.is_complex {
                t.values.magnitude()
            } else {
                t.values.as_real().into_owned()
            }
        })
        .collect();
    let probed = |i: &usize| {
        probes
            .iter()
            .any(|p| p.eq_ignore_ascii_case(&shown[*i].name))
    };
    let mut order: Vec<usize> = (0..shown.len()).collect();
    order.sort_by_key(|i| !probed(i));
    let watched: Vec<&[f64]> = order.iter().take(WATCHED).map(|&i| &ys[i][..]).collect();
    let keep = kept(&watched, plot.x.len());
    json!({
        "is_complex": plot.is_complex,
        "x_unit": plot.x_unit.symbol(),
        "x": keep.iter().map(|&i| rounded(plot.x[i], 10)).collect::<Vec<_>>(),
        "traces": shown.iter().zip(&ys).map(|(t, ys)| json!({
            "name": t.name,
            "unit": t.unit.symbol(),
            "y": keep.iter().map(|&i| rounded(ys.get(i).copied().unwrap_or(0.0), 5)).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

/// The schematic as the views take it, without the folders it was read from.
fn schematic(doc: &SchematicDocument) -> Value {
    fn forget_folders(v: &mut Value) {
        match v {
            Value::Object(map) => {
                for (key, v) in map.iter_mut() {
                    if let (true, Value::String(path)) =
                        (key.ends_with("file") || key.ends_with("file_path"), &mut *v)
                    {
                        if let Some(at) = path.rfind(['/', '\\']) {
                            *path = path.split_off(at + 1);
                        }
                    }
                    forget_folders(v);
                }
            }
            Value::Array(all) => all.iter_mut().for_each(forget_folders),
            _ => {}
        }
    }
    let mut v = serde_json::to_value(doc).unwrap_or_default();
    if let Some(map) = v.as_object_mut() {
        for of_no_use in ["warnings", "spice_directives", "source_hash"] {
            map.remove(of_no_use);
        }
    }
    forget_folders(&mut v);
    v
}

/// The whole page.
#[must_use]
pub fn page(shared: &Shared, doc: &SchematicDocument, plot: Option<&PlotData>) -> String {
    let mut data = serde_json::to_value(shared).unwrap_or_default();
    data["version"] = json!(env!("CARGO_PKG_VERSION"));
    data["schematic"] = schematic(doc);
    data["plot"] = plot.map_or(Value::Null, |p| waveforms(doc, p, &shared.probes));
    let modules: serde_json::Map<String, Value> = MODULES
        .iter()
        .map(|(name, text)| ((*name).to_string(), json!(text)))
        .collect();
    // Nothing in the data may end the script it is in.
    let quiet = |v: &Value| v.to_string().replace('<', "\\u003c");
    let title = shared
        .title
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let mut out = String::with_capacity(1 << 20);
    let mut rest = PAGE;
    while let Some(at) = rest.find("{{") {
        out.push_str(&rest[..at]);
        let end = rest[at..].find("}}").map_or(rest.len(), |e| at + e + 2);
        match &rest[at..end] {
            "{{title}}" => out.push_str(&title),
            "{{style}}" => out.push_str(STYLE),
            "{{compat}}" => out.push_str(COMPAT),
            "{{modules}}" => out.push_str(&quiet(&Value::Object(modules.clone()))),
            "{{data}}" => out.push_str(&quiet(&data)),
            other => out.push_str(other),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use probio_core::signal::{Trace, TraceValues};
    use probio_core::{TraceId, Unit};
    use probio_kicad::parse_kicad_sch_str;

    use super::*;

    #[test]
    fn every_module_the_page_needs_is_in_it() {
        for (name, text) in MODULES {
            for line in text.lines().filter(|l| l.contains("from './")) {
                let wants = line
                    .split("from './")
                    .nth(1)
                    .unwrap()
                    .split('\'')
                    .next()
                    .unwrap();
                assert!(
                    MODULES.iter().any(|(n, _)| *n == wants),
                    "{name} needs {wants}"
                );
            }
            assert!(!text.contains("</script"), "{name}");
        }
    }

    #[test]
    fn peaks_survive_and_folders_do_not() {
        let n = 100_000;
        let mut ys = vec![1.0; n];
        ys[54_321] = 9.0;
        #[allow(clippy::cast_precision_loss)]
        let plot = PlotData {
            title: String::new(),
            plot_name: "tran1".to_string(),
            is_complex: false,
            x_name: "time".to_string(),
            x_unit: Unit::Second,
            x: (0..n).map(|i| i as f64 * 1e-6).collect(),
            traces: vec![Trace {
                id: TraceId(0),
                name: "out".to_string(),
                unit: Unit::Volt,
                values: TraceValues::Real(ys),
            }],
        };
        let doc = parse_kicad_sch_str(
            "(kicad_sch (version 20231120) (generator \"eeschema\") (lib_symbols) \
             (text \"</script><b>\" (at 0 0 0)))",
            Path::new("/Users/someone/secret/board.kicad_sch"),
        )
        .unwrap();
        let shared = Shared {
            title: "A <b>board</b>".to_string(),
            notes: "</script><script>alert(1)</script>".to_string(),
            probes: vec!["out".to_string()],
            ..Shared::default()
        };
        let html = page(&shared, &doc, Some(&plot));
        assert!(html.contains("A &lt;b&gt;board"));
        assert!(
            html.contains("9.0") && html.contains("0.054321"),
            "the peak is gone"
        );
        assert!(!html.contains("someone"), "a folder is in the file");
        assert!(!html.contains("alert(1)</script>"));
        assert!(
            !html.contains("{{data}}") && html.len() < 2_000_000,
            "{}",
            html.len()
        );
    }

    #[test]
    fn numbers_keep_the_digits_that_matter() {
        assert_eq!(rounded(3.299_999_9, 5), 3.3);
        assert_eq!(rounded(-1.234_567e-9, 5), -1.2346e-9);
        assert_eq!(rounded(f64::NAN, 5), 0.0);
    }
}
