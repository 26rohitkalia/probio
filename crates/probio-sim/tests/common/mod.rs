//! What several of the tests need.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use probio_kicad::{parse_kicad_sch_str, SchematicDocument};
use probio_sim::discover_environment;

#[allow(dead_code)] // Not every test runs ngspice.
pub fn worker_files() -> Option<(PathBuf, PathBuf)> {
    let lib = discover_environment().libngspice_path?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent()?.parent()?;
    let bin = ["debug", "release"]
        .iter()
        .map(|p| {
            root.join("target")
                .join(p)
                .join(format!("probio-sim-worker{}", std::env::consts::EXE_SUFFIX))
        })
        .find(|p| p.is_file())?;
    Some((bin, lib))
}

/// A sheet from one line per part: reference, library symbol, value, then `pin=net`, where a pin
/// may carry its type (`VDD:power_in=+5V`) and stand on the right (`>OUT=NET`). `field:Name=Value` adds a field, `x` a no-connect.
pub fn sheet(lines: &str) -> SchematicDocument {
    let (mut symbols, mut placed, mut labels) = (String::new(), String::new(), String::new());
    for (k, line) in lines
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .enumerate()
    {
        let mut words = line.split_whitespace();
        let (reference, lib, value) = (
            words.next().unwrap(),
            words.next().unwrap(),
            words.next().unwrap().replace('_', " "),
        );
        let x = 100 * (k + 1);
        let (mut pins, mut fields) = (String::new(), String::new());
        for (i, word) in words.enumerate() {
            let (left, right) = word.split_once('=').unwrap();
            if let Some(name) = left.strip_prefix("field:") {
                let _ = write!(fields, "(property \"{name}\" \"{right}\")");
                continue;
            }
            let (name, kind) = left.split_once(':').unwrap_or((left, "passive"));
            let y = 5 * i;
            // `>` puts it on the right of the symbol.
            let (name, out) = name.strip_prefix('>').map_or((name, 0), |n| (n, 20));
            let x = x + out;
            let _ = write!(
                pins,
                "(pin {kind} line (at {out} -{y} 0) (length 0) (name \"{name}\") (number \"{}\"))",
                i + 1
            );
            if right == "x" {
                let _ = write!(labels, "(no_connect (at {x} {y}))");
            } else if !right.is_empty() {
                let _ = write!(labels, "(global_label \"{right}\" (at {x} {y} 0))");
            }
        }
        let symbol = lib.to_string();
        let local = symbol.rsplit(':').next().unwrap();
        let _ = write!(
            symbols,
            "(symbol \"{symbol}_{k}\" (symbol \"{local}_{k}_1_1\" {pins}))"
        );
        let _ = write!(
            placed,
            "(symbol (lib_id \"{symbol}_{k}\") (at {x} 0 0) (unit 1) (uuid \"{k}\") (property \"Reference\" \"{reference}\") (property \"Value\" \"{value}\") {fields})"
        );
    }
    let src = format!(
        "(kicad_sch (version 20231120) (generator \"eeschema\") (lib_symbols {symbols}) {placed} {labels})"
    );
    parse_kicad_sch_str(&src, Path::new("t.kicad_sch")).unwrap()
}
