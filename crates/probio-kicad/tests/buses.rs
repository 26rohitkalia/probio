//! Nets that only a bus joins, through the pins of sheets.

use std::collections::BTreeMap;
use std::path::PathBuf;

use probio_kicad::load_hierarchical_schematic;

const HEAD: &str = r#"(kicad_sch (version 20231120) (generator "test") (uuid "root")
 (bus_alias "MEM" (members "DQ[0..1]" "~{CS}"))
 (lib_symbols (symbol "T:P" (property "Reference" "U" (at 0 0 0)) (property "Value" "P" (at 0 0 0))
  (symbol "P_1_1" (pin passive line (at 0 0 0) (length 0) (name "A") (number "1")))))
"#;

fn pin(name: &str, x: i32, y: i32) -> String {
    format!(
        r#"(symbol (lib_id "T:P") (at {x} {y} 0) (unit 1) (uuid "{name}")
 (property "Reference" "{name}" (at 0 0 0)) (property "Value" "P" (at 0 0 0)))
"#
    )
}

fn wire(x: i32, y: i32, to: i32) -> String {
    format!("(wire (pts (xy {x} {y}) (xy {to} {y})))\n")
}

/// A sheet with a part on each net, and the bus named at its edge.
fn sheet(letter: &str, bus: &str, nets: &[&str]) -> String {
    let mut out = format!(
        "{HEAD}(hierarchical_label \"{bus}\" (at 0 0 0))\n(bus (pts (xy 0 0) (xy 0 90)))\n"
    );
    for (y, (i, net)) in (10..).step_by(10).zip(nets.iter().enumerate()) {
        out += &pin(&format!("{letter}{}", i + 1), 20, y);
        out += &wire(2, y, 20);
        out += "(label \"";
        out += net;
        out += &["\" (at 10 ", &y.to_string(), " 0))\n"].concat();
    }
    out + ")"
}

fn child(uuid: &str, pin: &str, x: i32) -> String {
    format!(
        r#"(sheet (at {x} 0) (size 20 20) (uuid "{uuid}") (property "Sheetname" "{uuid}" (at 0 0 0))
 (property "Sheetfile" "{uuid}.kicad_sch" (at 0 0 0)) (pin "{pin}" bidirectional (at {x} 10 0)))
"#
    )
}

fn nets_of(name: &str, files: &[(&str, String)]) -> BTreeMap<String, Vec<String>> {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("probio-bus-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (file, text) in files {
        std::fs::write(dir.join(file), text).unwrap();
    }
    let doc = load_hierarchical_schematic(&dir.join("root.kicad_sch")).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for p in &doc.pins {
        let net = &doc.nets[p.net.unwrap().0 as usize];
        assert!(net.pins.contains(&p.id));
        let part = doc.components[p.component.0 as usize].part.clone();
        out.entry(net.name.clone()).or_default().push(part);
    }
    out
}

fn partners(nets: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    let mut all: Vec<String> = nets.values().map(|p| p.join("+")).collect();
    all.sort();
    all
}

#[test]
fn a_group_carries_its_members_from_sheet_to_sheet() {
    let root = format!(
        "{HEAD}{}{}(bus (pts (xy 0 10) (xy 100 10)))\n)",
        child("a", "X{MEM}", 0),
        child("b", "Y{MEM}", 100)
    );
    let nets = nets_of(
        "group",
        &[
            ("root.kicad_sch", root),
            (
                "a.kicad_sch",
                sheet("A", "X{MEM}", &["X.DQ0", "X.DQ1", "X.~{CS}", "DQ0"]),
            ),
            (
                "b.kicad_sch",
                sheet("B", "Y{MEM}", &["Y.DQ0", "Y.DQ1", "Y.~{CS}"]),
            ),
        ],
    );
    // `DQ0` without the prefix is another net.
    assert_eq!(partners(&nets), ["A1+B1", "A2+B2", "A3+B3", "A4"]);
}

#[test]
fn rows_go_together_by_number_and_apart_without_a_line() {
    let two = |line: &str| {
        let root = format!(
            "{HEAD}{}{}{line})",
            child("a", "D[0..1]", 0),
            child("b", "Q[0..1]", 100)
        );
        [
            ("root.kicad_sch", root),
            ("a.kicad_sch", sheet("A", "D[0..1]", &["D0", "D1"])),
            ("b.kicad_sch", sheet("B", "Q[0..1]", &["Q0", "Q1"])),
        ]
    };
    let joined = nets_of("row", &two("(bus (pts (xy 0 10) (xy 100 10)))\n"));
    assert_eq!(partners(&joined), ["A1+B1", "A2+B2"]);
    let apart = nets_of("apart", &two(""));
    assert_eq!(partners(&apart), ["A1", "A2", "B1", "B2"]);
}

#[test]
fn wires_join_at_ends_and_junctions_only() {
    let root = |dot: &str| {
        format!(
            "{HEAD}{}{}(wire (pts (xy 0 0) (xy 20 0)))\n(wire (pts (xy 10 0) (xy 10 20)))\n{dot})",
            pin("U1", 0, 0),
            pin("U2", 10, 20)
        )
    };
    let without = nets_of("cross", &[("root.kicad_sch", root(""))]);
    assert_eq!(partners(&without), ["U1", "U2"]);
    let with = nets_of("dot", &[("root.kicad_sch", root("(junction (at 10 0))\n"))]);
    assert_eq!(partners(&with), ["U1+U2"]);
}
