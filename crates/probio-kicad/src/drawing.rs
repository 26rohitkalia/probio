//! What is written and drawn on a sheet besides its circuit: where KiCad puts the name and value of
//! each part, notes, headings and the frames around them.

use serde::{Deserialize, Serialize};

use crate::schematic::{parse_at, parse_fill, parse_stroke_width, SymbolGraphic};
use crate::sexpr::SexP;

/// KiCad's usual height of a letter, in millimetres.
const LETTER_MM: f64 = 1.27;

const fn letter() -> f64 {
    LETTER_MM
}

/// Where a text sits. Its box reaches from the anchor to the side that `dx` and `dy` point to:
/// `-1` left or up, `1` right or down, `0` centred on the anchor. Turned text is read upwards.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct TextSpot {
    pub x: f64,
    pub y: f64,
    pub dx: i8,
    pub dy: i8,
    pub vertical: bool,
    #[serde(default = "letter")]
    pub size: f64,
    /// The user hid it in KiCad.
    #[serde(default)]
    pub hidden: bool,
}

/// Words on a sheet that are not part of the circuit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SheetNote {
    pub text: String,
    pub spot: TextSpot,
    /// Which side its lines are flush with, along the direction they are read: `-1`, `0` or `1`.
    pub align: i8,
    /// Lines are broken at this width, if it is in a box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrap: Option<f64>,
}

/// `(hide yes)` in newer files, `(hide)` or a bare `hide` in older ones.
fn yes(node: &SexP, flag: &str) -> bool {
    let set = |n: &SexP| {
        let word = n.as_list().and_then(|i| i.get(1)).and_then(SexP::as_atom);
        word.map_or(true, |w| w == "yes")
    };
    node.find_child(flag).is_some_and(set)
        || node
            .as_list()
            .is_some_and(|items| items.iter().any(|i| i.as_atom() == Some(flag)))
}

/// Something in the node is marked `hide`, in the way of any KiCad version.
pub(crate) fn is_hidden(node: &SexP) -> bool {
    yes(node, "hide") || node.find_child("effects").is_some_and(|e| yes(e, "hide"))
}

pub(crate) fn letter_size(node: &SexP) -> f64 {
    node.find_child("effects")
        .and_then(|e| e.find_child("font"))
        .and_then(|f| f.find_child("size"))
        .and_then(|s| s.f64_at(1))
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(LETTER_MM)
}

/// Sides the text of a node reaches to in its own frame: right and down are positive.
fn reach(node: &SexP) -> (i8, i8) {
    let words = node
        .find_child("effects")
        .and_then(|e| e.find_child("justify"))
        .and_then(SexP::as_list)
        .unwrap_or(&[]);
    let has = |w: &str| words.iter().any(|i| i.as_atom() == Some(w));
    let side = |minus: bool, plus: bool| i8::from(plus) - i8::from(minus);
    (
        side(has("right"), has("left")),
        side(has("bottom"), has("top")),
    )
}

fn is_upright(angle_deg: f64) -> bool {
    (angle_deg.rem_euclid(180.0) - 90.0).abs() < 45.0
}

/// A text in its own right: a note, or the value of a part that is not turned.
fn free_spot(node: &SexP) -> TextSpot {
    let (x, y, angle) = parse_at(node.find_child("at"));
    let (along, across) = reach(node);
    let vertical = is_upright(angle);
    TextSpot {
        x,
        y,
        dx: if vertical { across } else { along },
        dy: if vertical { -along } else { across },
        vertical,
        size: letter_size(node),
        hidden: is_hidden(node),
    }
}

/// The name or value of a part. KiCad stores where it is on the sheet, but turns and mirrors the box
/// around that point together with the symbol, and then writes the text so it can still be read.
pub(crate) fn field_spot(
    node: &SexP,
    rotation_deg: f64,
    mirror_x: bool,
    mirror_y: bool,
) -> Option<TextSpot> {
    node.find_child("at")?;
    let own = free_spot(node);
    let (dx, dy) = match rotation_deg.rem_euclid(360.0) {
        r if (45.0..135.0).contains(&r) => (own.dy, -own.dx),
        r if (135.0..225.0).contains(&r) => (-own.dx, -own.dy),
        r if (225.0..315.0).contains(&r) => (-own.dy, own.dx),
        _ => (own.dx, own.dy),
    };
    Some(TextSpot {
        dx: if mirror_y { -dx } else { dx },
        dy: if mirror_x { -dy } else { dy },
        vertical: own.vertical != is_upright(rotation_deg),
        ..own
    })
}

fn words_of(node: &SexP) -> Option<String> {
    let text = node.as_list()?.get(1)?.as_atom()?;
    (!text.trim().is_empty()).then(|| text.replace("\\n", "\n"))
}

/// Notes and headings, in and out of boxes.
pub(crate) fn sheet_notes(root: &SexP) -> Vec<SheetNote> {
    let mut notes: Vec<SheetNote> = root
        .children_with_head("text")
        .filter_map(|n| {
            Some(SheetNote {
                text: words_of(n)?,
                spot: free_spot(n),
                align: -reach(n).0,
                wrap: None,
            })
        })
        .collect();
    for n in root.children_with_head("text_box") {
        let (Some(text), Some((x, y, w, h))) = (words_of(n), box_of(n)) else {
            continue;
        };
        let own = free_spot(n);
        let pad = own.size * 0.75;
        // In a box, text without a side starts at the left.
        let (along, across) = reach(n);
        let place = |from: f64, length: f64, side: i8| match side {
            1 => from + pad,
            -1 => from + length - pad,
            _ => from + length / 2.0,
        };
        let (dx, dy) = if own.vertical {
            (across, -along)
        } else {
            (along, across)
        };
        notes.push(SheetNote {
            text,
            spot: TextSpot {
                x: place(x, w, dx),
                y: place(y, h, dy),
                dx,
                dy,
                ..own
            },
            align: -along,
            wrap: Some((if own.vertical { h } else { w }) - 2.0 * pad),
        });
    }
    notes.retain(|n| !n.spot.hidden);
    notes
}

fn box_of(node: &SexP) -> Option<(f64, f64, f64, f64)> {
    let (x, y, _) = parse_at(node.find_child("at"));
    let size = node.find_child("size")?;
    Some((x, y, size.f64_at(1)?, size.f64_at(2)?))
}

/// Width of a bus and of the slanted lines that lead to it.
const BUS_MM: f64 = 0.3048;
const ENTRY_MM: f64 = 0.1524;

/// Lines and frames drawn on the sheet, in its coordinates.
pub(crate) fn sheet_outlines(root: &SexP) -> Vec<SymbolGraphic> {
    let point = |n: &SexP, name: &str| {
        let p = n.find_child(name)?;
        Some((p.f64_at(1)?, p.f64_at(2)?))
    };
    let mut out = Vec::new();
    for n in root.children_with_head("polyline") {
        let points: Vec<(f64, f64)> = n
            .find_child("pts")
            .into_iter()
            .flat_map(|p| p.children_with_head("xy"))
            .filter_map(|xy| Some((xy.f64_at(1)?, xy.f64_at(2)?)))
            .collect();
        if points.len() >= 2 {
            out.push(SymbolGraphic::Polyline {
                points,
                stroke_width: parse_stroke_width(n),
                fill: parse_fill(n),
            });
        }
    }
    // Buses carry no net of their own. They are drawn as what they are, thicker lines.
    let entries = root.children_with_head("bus_entry").filter_map(|n| {
        let ((x, y, _), size) = (parse_at(n.find_child("at")), n.find_child("size")?);
        Some(vec![(x, y), (x + size.f64_at(1)?, y + size.f64_at(2)?)])
    });
    for (points, stroke_width) in crate::bus::lines_of(root)
        .into_iter()
        .map(|p| (p, BUS_MM))
        .chain(entries.map(|p| (p, ENTRY_MM)))
    {
        out.push(SymbolGraphic::Polyline {
            points,
            stroke_width,
            fill: false,
        });
    }
    let frames = root
        .children_with_head("rectangle")
        .filter_map(|n| Some((n, point(n, "start")?, point(n, "end")?)))
        .chain(root.children_with_head("text_box").filter_map(|n| {
            let (x, y, w, h) = box_of(n)?;
            // A width below zero means no border.
            (parse_stroke_width(n) >= 0.0).then_some((n, (x, y), (x + w, y + h)))
        }));
    for (n, a, b) in frames {
        out.push(SymbolGraphic::Rectangle {
            x1: a.0,
            y1: a.1,
            x2: b.0,
            y2: b.1,
            stroke_width: parse_stroke_width(n),
            fill: parse_fill(n),
        });
    }
    for n in root.children_with_head("circle") {
        if let (Some(c), Some(radius)) = (
            point(n, "center"),
            n.find_child("radius").and_then(|r| r.f64_at(1)),
        ) {
            out.push(SymbolGraphic::Circle {
                cx: c.0,
                cy: c.1,
                radius,
                stroke_width: parse_stroke_width(n),
                fill: parse_fill(n),
            });
        }
    }
    for n in root.children_with_head("arc") {
        if let (Some(start), Some(mid), Some(end)) =
            (point(n, "start"), point(n, "mid"), point(n, "end"))
        {
            out.push(SymbolGraphic::Arc {
                start,
                mid,
                end,
                stroke_width: parse_stroke_width(n),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sexpr::parse_sexpr;

    fn spot(src: &str, rotation: f64, mirror_x: bool, mirror_y: bool) -> (i8, i8, bool) {
        let s = field_spot(&parse_sexpr(src).unwrap(), rotation, mirror_x, mirror_y).unwrap();
        (s.dx, s.dy, s.vertical)
    }

    #[test]
    fn a_name_keeps_its_side_when_the_part_is_turned() {
        let left = r#"(property "Value" "10k" (at 5 5 0) (effects (justify left)))"#;
        assert_eq!(spot(left, 0.0, false, false), (1, 0, false));
        assert_eq!(spot(left, 180.0, false, false), (-1, 0, false));
        assert_eq!(spot(left, 0.0, false, true), (-1, 0, false));
        // A resistor lying down: KiCad stores 90 so that its value is read level.
        let level = r#"(property "Value" "10k" (at 5 5 90) (effects))"#;
        assert_eq!(spot(level, 90.0, false, false), (0, 0, false));
        let level_left = r#"(property "Value" "10k" (at 5 5 90) (effects (justify left)))"#;
        assert_eq!(spot(level_left, 90.0, false, false), (-1, 0, false));
        assert_eq!(spot(level_left, 270.0, false, false), (1, 0, false));
        assert_eq!(spot(left, 90.0, false, false), (0, -1, true));
    }

    #[test]
    fn hidden_is_read_from_every_version() {
        for src in [
            r#"(property "Value" "x" (at 0 0 0) (hide yes) (effects))"#,
            r#"(property "Value" "x" (at 0 0 0) (effects (hide yes)))"#,
            r#"(property "Value" "x" (at 0 0 0) (effects (font (size 1 1)) hide))"#,
        ] {
            assert!(is_hidden(&parse_sexpr(src).unwrap()), "{src}");
        }
        let shown = r#"(property "Value" "x" (at 0 0 0) (hide no) (effects))"#;
        assert!(!is_hidden(&parse_sexpr(shown).unwrap()));
    }

    #[test]
    fn notes_and_frames_are_read() {
        let root = parse_sexpr(
            r#"(kicad_sch
              (text "BUCK STAGE" (at 10 20 0) (effects (font (size 3 3)) (justify left bottom)))
              (text_box "Set by R4" (at 50 50 0) (size 30 10) (stroke (width 0)) (effects (justify left top)))
              (polyline (pts (xy 0 0) (xy 100 0)) (stroke (width 0)))
              (rectangle (start 1 1) (end 9 9) (stroke (width 0))))"#,
        )
        .unwrap();
        let notes = sheet_notes(&root);
        assert_eq!(notes[0].text, "BUCK STAGE");
        assert_eq!((notes[0].spot.dx, notes[0].spot.dy), (1, -1));
        assert!((notes[0].spot.size - 3.0).abs() < 1e-9);
        assert_eq!((notes[1].spot.dx, notes[1].spot.dy), (1, 1));
        assert!(notes[1].wrap.unwrap() < 30.0);
        assert_eq!(sheet_outlines(&root).len(), 3);
    }
}
