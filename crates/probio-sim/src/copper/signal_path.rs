//! What a signal passes from its first pad to its last, one element after the other.

use probio_kicad::layout::{BoardLayout, Point};
use probio_kicad::SchematicDocument;
use serde::Serialize;

use super::crosstalk::cells_of;
use super::holes::{crossings, stub_of};
use super::pairs::Board;
use super::route::{route, Route};
use super::BoardCopper;

/// Places at which a track is looked at, at least this far apart.
const STEP_MM: f64 = 0.5;
const MOST_STEPS: f64 = 300.0;
/// A stretch of track is one element while its impedance stays within this share.
const ALIKE: f64 = 0.08;
/// Shorter stretches join the one before.
const SHORT_MM: f64 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ElementKind {
    /// A pad of a part at either end.
    Pad,
    Track,
    Via,
    /// A resistor or capacitor in the way.
    Series,
}

#[derive(Debug, Clone, Serialize)]
pub struct Element {
    pub kind: ElementKind,
    /// `U1.5`, a layer, or two layers of a via.
    pub name: String,
    pub mm: f64,
    /// Of a track, between both halves of a pair. None where nothing returns the current.
    pub ohm: Option<f64>,
    /// Of a via, what leads nowhere.
    pub stub_mm: Option<f64>,
    pub at: Point,
    pub layer: usize,
}

fn pad(layout: &BoardLayout, index: usize) -> Element {
    let p = &layout.pads[index];
    Element {
        kind: ElementKind::Pad,
        name: format!("{}.{}", p.reference, p.number),
        mm: 0.0,
        ohm: None,
        stub_mm: None,
        at: p.at,
        layer: p.layers.first().copied().unwrap_or(0),
    }
}

/// Tracks and vias between two pads.
fn leg(board: &Board, way: &Route, partner: Option<usize>, out: &mut Vec<Element>) {
    let layout = &board.copper.layout;
    let pitch = STEP_MM.max(way.mm() / MOST_STEPS);
    let vias = crossings(layout, way);
    let mut next = vias.iter().peekable();
    let mut add_vias = |until: f64, out: &mut Vec<Element>| {
        while let Some(c) = next.next_if(|c| c.mm <= until) {
            let name = |l: usize| layout.layers[l].name.as_str();
            let depth = |l: usize| layout.layers[l].depth_mm;
            out.push(Element {
                kind: ElementKind::Via,
                name: format!("{} to {}", name(c.layers[0]), name(c.layers[1])),
                mm: (depth(c.layers[0]) - depth(c.layers[1])).abs(),
                ohm: None,
                stub_mm: Some(stub_of(layout, c).0),
                at: layout.vias[c.via].at,
                layer: c.layers[0],
            });
        }
    };
    let mut done = 0.0;
    for (track, at) in cells_of(way, pitch) {
        add_vias(done + pitch / 2.0, out);
        done += pitch;
        let t = &layout.tracks[track];
        let ohm = board.slicer.ohm(t, at, partner);
        match out.last_mut() {
            Some(e) if e.kind == ElementKind::Track && e.layer == t.layer && alike(e.ohm, ohm) => {
                e.mm += pitch;
            }
            _ => out.push(Element {
                kind: ElementKind::Track,
                name: layout.layers[t.layer].name.clone(),
                mm: pitch,
                ohm,
                stub_mm: None,
                at,
                layer: t.layer,
            }),
        }
    }
    add_vias(f64::INFINITY, out);
}

fn alike(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => (a - b).abs() < ALIKE * a,
        (None, None) => true,
        _ => false,
    }
}

/// Short stretches of track, and those with nothing left between them, become part of the one before on the same layer.
fn tidy(all: Vec<Element>) -> Vec<Element> {
    let mut out: Vec<Element> = Vec::new();
    for e in all {
        if let Some(last) = out.last_mut().filter(|l| {
            let are_tracks = l.kind == ElementKind::Track && e.kind == ElementKind::Track;
            are_tracks
                && l.layer == e.layer
                && (l.mm.min(e.mm) < SHORT_MM + 0.01 || alike(l.ohm, e.ohm))
        }) {
            // What is longer says what they are.
            if e.mm > last.mm {
                (last.ohm, last.at) = (e.ohm, e.at);
            }
            last.mm += e.mm;
        } else {
            out.push(e);
        }
    }
    out
}

/// Follow a net, or a pair by either half of it, through what is in its way.
///
/// # Errors
/// If the net is not on the board, or its tracks join no two pads.
pub fn path_of(
    doc: &SchematicDocument,
    copper: &BoardCopper,
    net: &str,
) -> Result<Vec<Element>, String> {
    let board = Board::new(doc, copper);
    let layout = &copper.layout;
    let mut elements = Vec::new();
    let pair = board
        .pairs()
        .into_iter()
        .find(|p| p.names.iter().any(|n| n == net));
    let way = pair.as_ref().and_then(|p| Some((p, board.way(p)?)));
    if let Some((pair, way)) = way {
        let half = usize::from(pair.names[1] == net);
        for (i, l) in way.legs.iter().enumerate() {
            let route = &l.ways[half];
            let first = pad(layout, route.ends[0]);
            if i > 0 {
                let part = &layout.pads[route.ends[0]].reference;
                elements.push(Element {
                    kind: ElementKind::Series,
                    name: part.clone(),
                    ..first
                });
            } else {
                elements.push(first);
            }
            leg(&board, route, Some(l.on_board[1 - half]), &mut elements);
        }
        let last = way.legs.last().map(|l| l.ways[half].ends[1]);
        elements.extend(last.map(|p| pad(layout, p)));
        return Ok(tidy(elements));
    }
    let on_board = doc
        .nets
        .iter()
        .find(|n| n.name == net)
        .and_then(|n| board.places.get(&n.id.0))
        .ok_or_else(|| format!("{net} is not on the board"))?;
    let way = route(layout, *on_board, &[])
        .ok_or_else(|| format!("The tracks of {net} do not join two pads"))?;
    elements.push(pad(layout, way.ends[0]));
    leg(&board, &way, None, &mut elements);
    elements.push(pad(layout, way.ends[1]));
    Ok(tidy(elements))
}
