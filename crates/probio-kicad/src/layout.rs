//! The copper of a `.kicad_pcb`: tracks, vias, pads and the filled zones saved in the file.
//!
//! Lengths are in millimetres, in the board's own axes (y points down).

use std::collections::HashMap;

use crate::sexpr::{parse_sexpr, CstError, SexP};

pub type Point = [f64; 2];

/// What KiCad draws when a board does not say: 1 oz copper.
const COPPER_MM: f64 = 0.035;

#[derive(Debug, Clone, PartialEq)]
pub struct CopperLayer {
    pub name: String,
    pub thickness_mm: f64,
    /// Distance of its middle from the top of the board.
    pub depth_mm: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub net: usize,
    pub layer: usize,
    pub from: Point,
    pub to: Point,
    pub width: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Via {
    pub net: usize,
    pub at: Point,
    pub size: f64,
    pub drill: f64,
    /// First and last copper layer it joins.
    pub layers: (usize, usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pad {
    pub reference: String,
    pub number: String,
    pub net: Option<usize>,
    pub at: Point,
    pub layers: Vec<usize>,
    angle: f64,
    half: Point,
    round: bool,
    /// Extra copper of a pad with a custom shape, around its position and before its rotation.
    outlines: Vec<Vec<Point>>,
}

/// One island of a filled zone. Holes are cut in with slits, as KiCad saves them.
#[derive(Debug, Clone, PartialEq)]
pub struct Fill {
    pub net: usize,
    pub layer: usize,
    pub outline: Vec<Point>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoardLayout {
    pub layers: Vec<CopperLayer>,
    pub nets: Vec<String>,
    pub tracks: Vec<Track>,
    pub vias: Vec<Via>,
    pub pads: Vec<Pad>,
    pub fills: Vec<Fill>,
    /// Nets with a copper zone that has no fill saved in the file.
    pub unfilled: Vec<usize>,
}

/// Turn a point the way KiCad does: anticlockwise on screen.
fn turn([x, y]: Point, degrees: f64) -> Point {
    let (s, c) = degrees.to_radians().sin_cos();
    [x * c + y * s, y * c - x * s]
}

#[must_use]
pub fn distance(a: Point, b: Point) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// Even-odd test, which suits outlines with slits.
#[must_use]
pub fn is_inside(outline: &[Point], [x, y]: Point) -> bool {
    let mut inside = false;
    let mut j = outline.len().wrapping_sub(1);
    for (i, &[xi, yi]) in outline.iter().enumerate() {
        let [xj, yj] = outline[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

impl Pad {
    /// The point is on the pad, or no further than `margin` from it.
    #[must_use]
    pub fn contains(&self, point: Point, margin: f64) -> bool {
        let p = turn([point[0] - self.at[0], point[1] - self.at[1]], -self.angle);
        let (x, y) = (p[0].abs(), p[1].abs());
        let [hx, hy] = self.half;
        let on_main = if self.round {
            // A circle, or two half circles and what is between them.
            let r = hx.min(hy);
            (x - (hx - r)).max(0.0).hypot((y - (hy - r)).max(0.0)) <= r + margin
        } else {
            x <= hx + margin && y <= hy + margin
        };
        on_main || self.outlines.iter().any(|o| is_inside(o, p))
    }

    /// Its middle, and points around its edge.
    #[must_use]
    pub fn rim(&self) -> [Point; 9] {
        // A round pad does not reach into its corners.
        let c = if self.round { 0.7 } else { 1.0 };
        [
            [0.0, 0.0],
            [1.0, 0.0],
            [-1.0, 0.0],
            [0.0, 1.0],
            [0.0, -1.0],
            [c, c],
            [c, -c],
            [-c, c],
            [-c, -c],
        ]
        .map(|[x, y]| {
            let p = turn([x * self.half[0], y * self.half[1]], self.angle);
            [self.at[0] + p[0], self.at[1] + p[1]]
        })
    }

    /// No point of the pad is further than this from its position.
    #[must_use]
    pub fn reach(&self) -> f64 {
        self.outlines
            .iter()
            .flatten()
            .map(|p| p[0].hypot(p[1]))
            .fold(self.half[0].hypot(self.half[1]), f64::max)
    }
}

fn point(node: &SexP) -> Option<Point> {
    Some([node.f64_at(1)?, node.f64_at(2)?])
}

fn child_point(node: &SexP, tag: &str) -> Option<Point> {
    point(node.find_child(tag)?)
}

fn child_number(node: &SexP, tag: &str) -> Option<f64> {
    node.find_child(tag)?.f64_at(1)
}

fn child_text<'a>(node: &'a SexP, tag: &str) -> Option<&'a str> {
    node.find_child(tag)?.as_list()?.get(1)?.as_atom()
}

/// Points along the arc through three points, with the ends, a corner every 7.5° or less.
fn arc_points(start: Point, mid: Point, end: Point) -> Vec<Point> {
    let (ax, ay) = (mid[0] - start[0], mid[1] - start[1]);
    let (bx, by) = (end[0] - start[0], end[1] - start[1]);
    let cross = 2.0 * (ax * by - ay * bx);
    if cross.abs() < 1e-9 {
        return vec![start, end];
    }
    let (a2, b2) = (ax * ax + ay * ay, bx * bx + by * by);
    let centre = [
        start[0] + (by * a2 - ay * b2) / cross,
        start[1] + (ax * b2 - bx * a2) / cross,
    ];
    let radius = distance(centre, start);
    let angle = |p: Point| (p[1] - centre[1]).atan2(p[0] - centre[0]);
    let full = std::f64::consts::TAU;
    let (from, through, to) = (angle(start), angle(mid), angle(end));
    let forward = (to - from).rem_euclid(full);
    let sweep = if (through - from).rem_euclid(full) <= forward {
        forward
    } else {
        forward - full
    };
    let mut points = vec![start];
    let steps = (1..=48)
        .find(|&n| sweep.abs() / f64::from(n) <= 7.5_f64.to_radians())
        .unwrap_or(48);
    for k in 1..steps {
        let a = from + sweep * f64::from(k) / f64::from(steps);
        points.push([centre[0] + radius * a.cos(), centre[1] + radius * a.sin()]);
    }
    points.push(end);
    points
}

fn outline(node: &SexP) -> Vec<Point> {
    let mut points = Vec::new();
    for item in node
        .find_child("pts")
        .and_then(SexP::as_list)
        .into_iter()
        .flatten()
    {
        match item.head() {
            Some("xy") => points.extend(point(item)),
            Some("arc") => {
                if let (Some(a), Some(m), Some(b)) = (
                    child_point(item, "start"),
                    child_point(item, "mid"),
                    child_point(item, "end"),
                ) {
                    points.extend(arc_points(a, m, b));
                }
            }
            _ => {}
        }
    }
    points
}

/// Numbers for net names. Files up to KiCad 9 list the nets and refer to them by number; later
/// ones only use names.
#[derive(Default)]
struct Nets {
    names: Vec<String>,
    by_name: HashMap<String, usize>,
    listed: HashMap<String, String>,
}

impl Nets {
    fn of(&mut self, node: &SexP) -> Option<usize> {
        let word = child_text(node, "net")?;
        let name = self
            .listed
            .get(word)
            .cloned()
            .unwrap_or_else(|| word.to_string());
        if name.is_empty() {
            return None;
        }
        if let Some(&id) = self.by_name.get(&name) {
            return Some(id);
        }
        self.names.push(name.clone());
        self.by_name.insert(name, self.names.len() - 1);
        Some(self.names.len() - 1)
    }
}

fn read_layers(root: &SexP) -> Vec<CopperLayer> {
    let names: Vec<&str> = root
        .find_child("layers")
        .and_then(SexP::as_list)
        .into_iter()
        .flatten()
        .filter_map(|l| l.as_list()?.get(1)?.as_atom())
        .filter(|n| n.ends_with(".Cu"))
        .collect();
    let mut layers: Vec<CopperLayer> = Vec::new();
    let mut depth = 0.0;
    for layer in root
        .find_child("setup")
        .and_then(|s| s.find_child("stackup"))
        .and_then(SexP::as_list)
        .into_iter()
        .flatten()
        .filter(|l| l.head() == Some("layer"))
    {
        let name = layer
            .as_list()
            .and_then(|l| l.get(1))
            .and_then(SexP::as_atom)
            .unwrap_or_default();
        // A dielectric of several sheets lists the thickness of each.
        let thickness: f64 = layer
            .children_with_head("thickness")
            .filter_map(|t| t.f64_at(1))
            .sum();
        if names.contains(&name) {
            let thickness = if thickness > 0.0 {
                thickness
            } else {
                COPPER_MM
            };
            layers.push(CopperLayer {
                name: name.to_string(),
                thickness_mm: thickness,
                depth_mm: depth + thickness / 2.0,
            });
            depth += thickness;
        } else {
            depth += thickness;
        }
    }
    if layers.len() == names.len() && !layers.is_empty() {
        return layers;
    }
    // No stackup in the file: layers at equal distances, F.Cu first and B.Cu last.
    let total = root
        .find_child("general")
        .and_then(|g| child_number(g, "thickness"))
        .unwrap_or(1.6);
    let mut ordered = names;
    ordered.sort_by_key(|n| match *n {
        "F.Cu" => 0,
        "B.Cu" => u32::MAX,
        n => n
            .trim_start_matches("In")
            .trim_end_matches(".Cu")
            .parse()
            .unwrap_or(1),
    });
    let gaps = u32::try_from(ordered.len().saturating_sub(1).max(1)).map_or(1.0, f64::from);
    ordered
        .iter()
        .zip(0_u32..)
        .map(|(name, k)| CopperLayer {
            name: (*name).to_string(),
            thickness_mm: COPPER_MM,
            depth_mm: total * f64::from(k) / gaps,
        })
        .collect()
}

fn read_pad(
    pad: &SexP,
    reference: &str,
    home: (Point, f64),
    layers: &[CopperLayer],
    nets: &mut Nets,
) -> Option<Pad> {
    let items = pad.as_list()?;
    let number = items.get(1)?.as_atom()?.to_string();
    let shape = items.get(3)?.as_atom()?;
    let on: Vec<&str> = pad
        .find_child("layers")?
        .as_list()?
        .iter()
        .skip(1)
        .filter_map(SexP::as_atom)
        .collect();
    let last = layers.len().saturating_sub(1);
    let copper: Vec<usize> = layers
        .iter()
        .enumerate()
        .filter(|(i, l)| {
            on.iter().any(|n| {
                *n == "*.Cu" || *n == l.name || (*n == "F&B.Cu" && (*i == 0 || *i == last))
            })
        })
        .map(|(i, _)| i)
        .collect();
    if copper.is_empty() || items.get(2)?.as_atom()? == "np_thru_hole" {
        return None;
    }
    let place = pad.find_child("at")?;
    let angle = place.f64_at(3).unwrap_or(0.0);
    let moved = turn(point(place)?, home.1);
    let mut at = [home.0[0] + moved[0], home.0[1] + moved[1]];
    if let Some(offset) = pad
        .find_child("drill")
        .and_then(|d| child_point(d, "offset"))
    {
        let offset = turn(offset, angle);
        at = [at[0] + offset[0], at[1] + offset[1]];
    }
    let size = child_point(pad, "size")?;
    let anchor_round = pad
        .find_child("options")
        .and_then(|o| child_text(o, "anchor"))
        == Some("circle");
    Some(Pad {
        reference: reference.to_string(),
        number,
        net: nets.of(pad),
        at,
        layers: copper,
        angle,
        half: [size[0] / 2.0, size[1] / 2.0],
        round: matches!(shape, "circle" | "oval") || (shape == "custom" && anchor_round),
        outlines: pad
            .find_child("primitives")
            .into_iter()
            .flat_map(|p| p.children_with_head("gr_poly"))
            .map(outline)
            .filter(|o| o.len() > 2)
            .collect(),
    })
}

fn reference_of(footprint: &SexP) -> &str {
    let second_is = |node: &&SexP, word: &str| {
        node.as_list()
            .and_then(|l| l.get(1))
            .and_then(SexP::as_atom)
            == Some(word)
    };
    footprint
        .children_with_head("property")
        .find(|p| second_is(p, "Reference"))
        .or_else(|| {
            footprint
                .children_with_head("fp_text")
                .find(|p| second_is(p, "reference"))
        })
        .and_then(|p| p.as_list()?.get(2)?.as_atom())
        .unwrap_or_default()
}

/// Read the copper of a board.
pub fn read_layout(source: &str) -> Result<BoardLayout, CstError> {
    let root = parse_sexpr(source)?;
    let layers = read_layers(&root);
    let layer_id = |name: &str| layers.iter().position(|l| l.name == name);
    let mut nets = Nets::default();
    for net in root.children_with_head("net").filter_map(SexP::as_list) {
        if let (Some(id), Some(name)) = (
            net.get(1).and_then(SexP::as_atom),
            net.get(2).and_then(SexP::as_atom),
        ) {
            nets.listed.insert(id.to_string(), name.to_string());
        }
    }
    let mut out = BoardLayout::default();
    for node in root.as_list().into_iter().flatten() {
        match node.head() {
            Some(kind @ ("segment" | "arc")) => {
                let (Some(net), Some(layer), Some(from), Some(to), Some(width)) = (
                    nets.of(node),
                    child_text(node, "layer").and_then(layer_id),
                    child_point(node, "start"),
                    child_point(node, "end"),
                    child_number(node, "width").filter(|w| *w > 0.0),
                ) else {
                    continue;
                };
                let points = match child_point(node, "mid").filter(|_| kind == "arc") {
                    Some(mid) => arc_points(from, mid, to),
                    None => vec![from, to],
                };
                out.tracks.extend(points.windows(2).map(|p| Track {
                    net,
                    layer,
                    from: p[0],
                    to: p[1],
                    width,
                }));
            }
            Some("via") => {
                let ends: Vec<usize> = node
                    .find_child("layers")
                    .and_then(SexP::as_list)
                    .into_iter()
                    .flatten()
                    .filter_map(|l| layer_id(l.as_atom()?))
                    .collect();
                if let (Some(net), Some(at), Some(size), Some(&a), Some(&b)) = (
                    nets.of(node),
                    child_point(node, "at"),
                    child_number(node, "size"),
                    ends.iter().min(),
                    ends.iter().max(),
                ) {
                    out.vias.push(Via {
                        net,
                        at,
                        size,
                        drill: child_number(node, "drill").unwrap_or(size / 2.0),
                        layers: (a, b),
                    });
                }
            }
            Some("footprint" | "module") => {
                let Some(place) = node.find_child("at") else {
                    continue;
                };
                let home = (
                    point(place).unwrap_or_default(),
                    place.f64_at(3).unwrap_or(0.0),
                );
                let reference = reference_of(node);
                for pad in node.children_with_head("pad") {
                    out.pads
                        .extend(read_pad(pad, reference, home, &layers, &mut nets));
                }
            }
            Some("zone") if node.find_child("keepout").is_none() => {
                let Some(net) = nets.of(node) else { continue };
                let before = out.fills.len();
                for fill in node.children_with_head("filled_polygon") {
                    let layer = child_text(fill, "layer")
                        .or_else(|| child_text(node, "layer"))
                        .and_then(layer_id);
                    let outline = outline(fill);
                    if let (Some(layer), true) = (layer, outline.len() > 2) {
                        out.fills.push(Fill {
                            net,
                            layer,
                            outline,
                        });
                    }
                }
                if out.fills.len() == before && !out.unfilled.contains(&net) {
                    out.unfilled.push(net);
                }
            }
            _ => {}
        }
    }
    // An island may be too small to keep in one zone while another zone covers the net.
    let filled: Vec<usize> = out.fills.iter().map(|f| f.net).collect();
    out.unfilled.retain(|n| !filled.contains(n));
    out.layers = layers;
    out.nets = nets.names;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_board_in_both_ways_of_naming_nets() {
        let board = |table: &str, net: &str| {
            format!(
                r#"(kicad_pcb (general (thickness 1.6))
                (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal) (5 "F.SilkS" user))
                {table}
                (footprint "x" (layer "F.Cu") (at 10 20 90) (property "Reference" "U7")
                  (pad "3" smd roundrect (at 2 1 90) (size 1 0.5) (layers "F.Cu" "F.Mask") (net {net}))
                  (pad "" np_thru_hole circle (at 0 0) (size 1 1) (drill 1) (layers "*.Cu")))
                (segment (start 0 0) (end 3 4) (width 0.2) (layer "B.Cu") (net {net}))
                (arc (start 1 0) (mid 0 1) (end -1 0) (width 0.2) (layer "F.Cu") (net {net}))
                (via (at 1 1) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net {net}))
                (zone (net {net}) (layer "F.Cu") (polygon (pts (xy 0 0) (xy 1 0) (xy 1 1)))))"#
            )
        };
        let old = read_layout(&board(r#"(net 0 "") (net 1 "+5V")"#, "1")).unwrap();
        let new = read_layout(&board("", r#""+5V""#)).unwrap();
        assert_eq!(old, new);
        assert_eq!(old.nets, ["+5V"]);
        assert_eq!(old.unfilled, [0]);
        let names: Vec<&str> = old.layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]);
        assert_eq!(old.vias[0].layers, (0, 3));
        assert_eq!(old.pads.len(), 1);
        let pad = &old.pads[0];
        assert_eq!((pad.reference.as_str(), pad.number.as_str()), ("U7", "3"));
        // A quarter turn anticlockwise takes (2, 1) to (1, -2), y pointing down.
        assert!(distance(pad.at, [11.0, 18.0]) < 1e-9, "{:?}", pad.at);
        // The pad is turned as well, so it is longer in y.
        assert!(pad.contains([11.0, 18.45], 0.0) && !pad.contains([11.45, 18.0], 0.0));
        // Half a circle of radius 1 comes to nearly π.
        let arc: f64 = old.tracks[1..].iter().map(|t| distance(t.from, t.to)).sum();
        assert!((arc - std::f64::consts::PI).abs() < 0.01, "{arc}");
    }
}
