//! Boards drawn with symbols and names of one's own: supplies on plain labels, no `GND`, parts whose
//! symbol says nothing but a part number.

use std::fmt::Write as _;
use std::path::Path;

use probio_kicad::{parse_kicad_sch_str, SchematicDocument};
use probio_sim::{build_spice_deck, AnalysisConfig, DeckOptions, GeneratedDeck, RailSource};

/// `(reference, value, [(pin number, pin name, net)])`, each pin with a label of its own.
type Part<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str, &'a str)]);

fn sheet(parts: &[Part]) -> SchematicDocument {
    let mut symbols = String::new();
    let mut placed = String::new();
    for (i, (reference, value, pins)) in parts.iter().enumerate() {
        let x = 100 * (i + 1);
        let mut drawn = String::new();
        for (k, (number, name, net)) in pins.iter().enumerate() {
            let y = 10 * k;
            let _ = write!(
                drawn,
                r#"(pin passive line (at 0 {} 0) (length 2) (name "{name}") (number "{number}"))"#,
                -10 * i64::try_from(k).unwrap()
            );
            let _ = write!(placed, r#"(label "{net}" (at {x} {} 0))"#, 100 + y);
        }
        let _ = write!(
            symbols,
            r#"(symbol "Mine:{reference}" (symbol "{reference}_1_1" {drawn}))"#
        );
        let _ = write!(
            placed,
            r#"(symbol (lib_id "Mine:{reference}") (at {x} 100 0) (unit 1) (uuid "u{i}")
               (property "Reference" "{reference}") (property "Value" "{value}"))"#
        );
    }
    let src =
        format!(r#"(kicad_sch (version 20250114) (uuid "root") (lib_symbols {symbols}) {placed})"#);
    parse_kicad_sch_str(&src, Path::new("mine.kicad_sch")).unwrap()
}

fn deck(doc: &SchematicDocument) -> GeneratedDeck {
    build_spice_deck(
        doc,
        &AnalysisConfig::OperatingPoint,
        &DeckOptions::default(),
    )
    .unwrap()
}

/// The line of `deck` that starts with this.
fn line<'a>(deck: &'a GeneratedDeck, start: &str) -> &'a str {
    deck.spice_deck
        .lines()
        .find(|l| l.starts_with(start))
        .unwrap_or_else(|| panic!("no {start} in\n{}", deck.spice_deck))
}

#[test]
fn a_drawing_without_gnd_is_measured_against_its_return() {
    let doc = sheet(&[
        ("R1", "10k", &[("1", "~", "V12"), ("2", "~", "OUT")]),
        ("R2", "10k", &[("1", "~", "OUT"), ("2", "~", "PRI0")]),
        ("R3", "1k", &[("1", "~", "V33"), ("2", "~", "LOG0")]),
    ]);
    assert_eq!(doc.assumed_ground.as_deref(), Some("PRI0"));
    let deck = deck(&doc);
    assert!(line(&deck, "R2 ").contains(" 0 "), "{}", line(&deck, "R2 "));
    // The other side's zero is kept near ours, not joined to it.
    assert!(line(&deck, "R3 ").contains("LOG0"));
    assert!(line(&deck, "G_ZERO_").contains("LOG0"));
}

#[test]
fn gnd_stays_the_ground_where_there_is_one() {
    let doc = sheet(&[
        ("R1", "10k", &[("1", "~", "OUT"), ("2", "~", "GND")]),
        ("R2", "10k", &[("1", "~", "OUT"), ("2", "~", "SEC_RET")]),
    ]);
    assert_eq!(doc.assumed_ground, None);
    assert!(doc.nets.iter().any(|n| n.name == "GND" && n.is_ground));
    assert!(doc.nets.iter().any(|n| n.name == "SEC_RET" && n.is_return));
}

#[test]
fn a_supply_can_be_a_plain_label() {
    let doc = sheet(&[
        ("R1", "10k", &[("1", "~", "V33"), ("2", "~", "GND")]),
        ("R2", "10k", &[("1", "~", "12V"), ("2", "~", "V5_OK")]),
    ]);
    let deck = deck(&doc);
    let held: Vec<_> = deck
        .rails
        .iter()
        .filter(|r| r.from == RailSource::Name)
        .map(|r| (r.net.as_str(), r.volts))
        .collect();
    assert_eq!(held, [("V33", Some(3.3)), ("12V", Some(12.0))]);
}

#[test]
fn a_surge_protector_is_not_a_diode_across_the_supply() {
    let doc = sheet(&[
        (
            "D1",
            "TPD1E05U06",
            &[("1", "IO", "V33"), ("2", "GND", "GND")],
        ),
        (
            "D2",
            "SM712-02HTG",
            &[("1", "A", "BUSA"), ("2", "B", "BUSB"), ("3", "GND", "GND")],
        ),
    ]);
    let deck = deck(&doc);
    for d in ["D1", "D2"] {
        let note = deck.model_notes.iter().find(|n| n.reference == d).unwrap();
        assert!(
            note.left_out && note.reason.contains("surge"),
            "{}",
            note.reason
        );
    }
}

#[test]
fn pin_1_of_an_unnamed_diode_is_the_cathode() {
    let doc = sheet(&[("D1", "SS56", &[("1", "1", "SW"), ("2", "2", "GND")])]);
    let deck = deck(&doc);
    let words: Vec<&str> = line(&deck, "D1 ").split_whitespace().collect();
    assert_eq!(words[1..3], ["0", "SW"], "{words:?}");
}

#[test]
fn a_transistor_is_known_by_its_pins() {
    let doc = sheet(&[
        (
            "Q1",
            "BSS138",
            &[("1", "G", "G"), ("2", "S", "GND"), ("3", "D", "OUT")],
        ),
        (
            "Q2",
            "STF40N60M2",
            &[("1", "G", "G"), ("2", "D", "OUT"), ("3", "S", "GND")],
        ),
        (
            "Q3",
            "BSS84",
            &[("1", "~", "G"), ("2", "~", "GND"), ("3", "~", "OUT")],
        ),
    ]);
    let deck = deck(&doc);
    for q in ["Q1", "Q2", "Q3"] {
        let card = line(&deck, &format!("M_{q} "));
        let words: Vec<&str> = card.split_whitespace().collect();
        assert_eq!(words[1..4], ["OUT", "G", "0"], "{card}");
    }
}

#[test]
fn tl431_is_wired_by_the_names_of_its_pins() {
    let named = sheet(&[(
        "U1",
        "TL431BIDBZR",
        &[("1", "K", "KA"), ("2", "REF", "DIV"), ("3", "A", "GND")],
    )]);
    let deck_named = deck(&named);
    let words: Vec<&str> = line(&deck_named, "X").split_whitespace().collect();
    assert_eq!(words[1..4], ["DIV", "0", "KA"], "{words:?}");
    let silent = sheet(&[(
        "U1",
        "TL431",
        &[("1", "~", "KA"), ("2", "~", "DIV"), ("3", "~", "GND")],
    )]);
    let note = &deck(&silent).model_notes[0];
    assert!(
        note.left_out && note.reason.contains("REF"),
        "{}",
        note.reason
    );
}

#[test]
fn a_chip_drawn_as_one_box_has_all_its_amplifiers() {
    let named = sheet(&[(
        "U1",
        "TLV9062",
        &[
            ("1", "OA", "A"),
            ("2", "-A", "A"),
            ("3", "+A", "IN"),
            ("4", "V-", "GND"),
            ("5", "+B", "A"),
            ("6", "-B", "B"),
            ("7", "OB", "B"),
            ("8", "V+", "V33"),
        ],
    )]);
    let silent = sheet(&[(
        "U1",
        "TLV1702",
        &[
            ("1", "~", "A"),
            ("2", "~", "LOW"),
            ("3", "~", "IN"),
            ("4", "~", "GND"),
            ("5", "~", "IN"),
            ("6", "~", "HIGH"),
            ("7", "~", "B"),
            ("8", "~", "V33"),
        ],
    )]);
    let of = |doc: &SchematicDocument| -> Vec<String> {
        deck(doc)
            .spice_deck
            .lines()
            .filter(|l| l.starts_with("X_U1"))
            .map(|l| l.split_whitespace().skip(1).collect::<Vec<_>>().join(" "))
            .collect()
    };
    assert_eq!(
        of(&named),
        ["IN A V33 0 A OPAMP_RAIL", "A B V33 0 B OPAMP_RAIL"]
    );
    assert_eq!(
        of(&silent),
        ["IN LOW V33 0 A LM393", "IN HIGH V33 0 B LM393"]
    );
}

#[test]
#[allow(clippy::type_complexity)]
fn a_supply_behind_a_bead_is_fed_through_it() {
    let two = |name,
               a,
               b|
     -> (
        &'static str,
        &'static str,
        [(&'static str, &'static str, &'static str); 2],
    ) {
        (
            name,
            if name == "R9" { "10k" } else { "0R" },
            [("1", "~", a), ("2", "~", b)],
        )
    };
    let held = |parts: &[(&str, &str, [(&str, &str, &str); 2])]| -> Vec<String> {
        let parts: Vec<Part> = parts.iter().map(|(r, v, p)| (*r, *v, &p[..])).collect();
        deck(&sheet(&parts))
            .spice_deck
            .lines()
            .filter_map(|l| l.strip_prefix("V_PWR_")?.split_whitespace().next())
            .map(str::to_string)
            .collect()
    };
    let load = |r, net| (r, "1k", [("1", "~", net), ("2", "~", "GND")]);
    let bead = |r, a, b| (r, "600R@100MHz", [("1", "~", a), ("2", "~", b)]);
    // Whichever way round, the one with the most on it gives the power.
    let much = [load("R1", "V33"), load("R2", "V33"), load("R3", "AV33")];
    for (a, b) in [("V33", "AV33"), ("AV33", "V33")] {
        assert_eq!(held(&[&much[..], &[bead("FB1", a, b)]].concat()), ["V33"]);
    }
    // Through one to the next, and through a jumper.
    let chain = [
        &much[..],
        &[bead("FB1", "V33", "3V3"), two("R8", "3V3", "AV33")],
    ]
    .concat();
    assert_eq!(held(&chain), ["V33"]);
    // Ten kiloohms feed nothing, and neither does another voltage.
    assert_eq!(
        held(&[&much[..], &[two("R9", "V33", "AV33")]].concat()).len(),
        2
    );
    let other = [&much[..], &[load("R4", "V5"), bead("FB1", "V33", "V5")]].concat();
    assert_eq!(held(&other).len(), 3);
}
