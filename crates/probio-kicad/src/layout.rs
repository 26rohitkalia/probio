//! The copper of a `.kicad_pcb`: tracks, vias, pads and the filled zones saved in the file.
//!
//! Lengths are in millimetres, in the board's own axes (y points down).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::sexpr::{content_hash_fnv64, parse_sexpr, save_with_backup, CstError, SexP};

pub type Point = [f64; 2];

/// What KiCad draws when a board does not say: 1 oz copper.
const COPPER_MM: f64 = 0.035;

#[derive(Debug, Clone, PartialEq)]
pub struct CopperLayer {
    pub name: String,
    pub thickness_mm: f64,
    /// Distance of its middle from the top of the board.
    pub depth_mm: f64,
    /// What is between it and the next one, if the board says.
    pub below: Option<Dielectric>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dielectric {
    pub permittivity: f64,
    pub loss_tangent: f64,
}

fn not_in_file() -> usize {
    usize::MAX
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub net: usize,
    pub layer: usize,
    pub from: Point,
    pub to: Point,
    pub width: f64,
    /// Which `segment` or `arc` of the file it is, counted from the top. An arc becomes several.
    /// One that is not in the file has [`usize::MAX`], and neither is one that is sent somewhere.
    #[serde(skip, default = "not_in_file")]
    pub source: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Via {
    pub net: usize,
    pub at: Point,
    pub size: f64,
    pub drill: f64,
    /// First and last copper layer it joins.
    pub layers: (usize, usize),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pad {
    pub reference: String,
    pub number: String,
    pub net: Option<usize>,
    pub at: Point,
    pub layers: Vec<usize>,
    angle: f64,
    half: Point,
    round: bool,
    /// Radius of its corners, if it is a rectangle.
    corner: f64,
    /// Widest size of its hole, 0 without one.
    pub hole: f64,
    /// From the pad to the die, as the footprint states it. 0 if it does not.
    pub die_mm: f64,
    /// Extra copper of a pad with a custom shape, around its position and before its rotation.
    outlines: Vec<Vec<Point>>,
}

/// One island of a filled zone. Holes are cut in with slits, as KiCad saves them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fill {
    pub net: usize,
    pub layer: usize,
    pub outline: Vec<Point>,
}

/// A footprint, as the space it takes.
#[derive(Debug, Clone, PartialEq)]
pub struct Footprint {
    pub reference: String,
    /// What KiCad knows it by.
    pub id: String,
    pub back: bool,
    /// Corners of its courtyard, or of what it consists of if it has none.
    pub corners: [Point; 4],
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoardLayout {
    pub layers: Vec<CopperLayer>,
    pub nets: Vec<String>,
    pub tracks: Vec<Track>,
    pub vias: Vec<Via>,
    pub pads: Vec<Pad>,
    pub fills: Vec<Fill>,
    /// The file says what the board is made of. Without it, layers are taken to be at equal
    /// distances and of 1 oz copper.
    pub has_stackup: bool,
    /// Nets with a copper zone that has no fill saved in the file.
    pub unfilled: Vec<usize>,
    pub footprints: Vec<Footprint>,
    /// What KiCad knows each `segment` and `arc` of the file by, counted as in [`Track::source`].
    pub track_ids: Vec<String>,
    /// The edge of the board and of cut-outs, as separate lines.
    pub edges: Vec<Vec<Point>>,
    /// Holes without copper in them, as closed outlines.
    pub bores: Vec<Vec<Point>>,
}

impl BoardLayout {
    /// A number that is the same for the same board, whatever order its items are written in: KiCad
    /// sorts them when it saves. To the nearest ten nanometres.
    #[must_use]
    pub fn fingerprint(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        #[allow(clippy::cast_possible_truncation)]
        fn put(h: &mut DefaultHasher, all: &[f64]) {
            for v in all {
                ((v * 1e5).round() as i64).hash(h);
            }
        }
        let mut sum = 0_u64;
        let mut add = |kind: u8, item: &dyn Fn(&mut DefaultHasher)| {
            let mut h = DefaultHasher::new();
            kind.hash(&mut h);
            item(&mut h);
            sum = sum.wrapping_add(h.finish());
        };
        let net = |n: usize| self.nets.get(n);
        for (i, l) in self.layers.iter().enumerate() {
            add(0, &|h| {
                (i, &l.name).hash(h);
                put(h, &[l.thickness_mm, l.depth_mm]);
                let below = l.below.map(|d| [d.permittivity, d.loss_tangent]);
                put(h, below.as_ref().map_or(&[], |b| &b[..]));
            });
        }
        for t in &self.tracks {
            add(1, &|h| {
                (net(t.net), t.layer).hash(h);
                put(h, &[t.from[0], t.from[1], t.to[0], t.to[1], t.width]);
            });
        }
        for v in &self.vias {
            add(2, &|h| {
                (net(v.net), v.layers).hash(h);
                put(h, &[v.at[0], v.at[1], v.size, v.drill]);
            });
        }
        for p in &self.pads {
            add(3, &|h| {
                (&p.reference, &p.number, p.net.and_then(net), &p.layers).hash(h);
                put(
                    h,
                    &[p.at[0], p.at[1], p.angle, p.half[0], p.half[1], p.hole],
                );
                p.round.hash(h);
                put(h, &[p.corner]);
                p.outlines.iter().for_each(|o| put(h, o.as_flattened()));
            });
        }
        for f in &self.fills {
            add(4, &|h| {
                (net(f.net), f.layer).hash(h);
                put(h, f.outline.as_flattened());
            });
        }
        for f in &self.footprints {
            add(5, &|h| {
                (&f.reference, f.back).hash(h);
                put(h, f.corners.as_flattened());
            });
        }
        for e in &self.edges {
            add(6, &|h| put(h, e.as_flattened()));
        }
        for b in &self.bores {
            add(7, &|h| put(h, b.as_flattened()));
        }
        sum
    }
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
    /// A pad that isn't on the board yet, `half` its sides wide each way.
    #[must_use]
    pub fn rectangle(reference: &str, net: usize, at: Point, layer: usize, half: Point) -> Self {
        Self {
            reference: reference.to_string(),
            number: String::new(),
            net: Some(net),
            at,
            layers: vec![layer],
            angle: 0.0,
            half,
            round: false,
            corner: 0.0,
            hole: 0.0,
            die_mm: 0.0,
            outlines: Vec::new(),
        }
    }

    /// The same pad after its part is turned around `pivot` and put with it at `to`.
    #[must_use]
    pub fn moved(&self, pivot: Point, to: Point, degrees: f64) -> Self {
        let p = turn([self.at[0] - pivot[0], self.at[1] - pivot[1]], degrees);
        Self {
            at: [to[0] + p[0], to[1] + p[1]],
            angle: self.angle + degrees,
            ..self.clone()
        }
    }

    /// Half of its sides, before it is turned.
    #[must_use]
    pub fn half(&self) -> Point {
        self.half
    }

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

    /// Its copper as outlines.
    #[must_use]
    pub fn shape(&self) -> Vec<Vec<Point>> {
        let [hx, hy] = self.half;
        let main: Vec<Point> = if self.round {
            let r = hx.min(hy);
            rounded([hx, hy], r, 24)
        } else {
            vec![[-hx, -hy], [hx, -hy], [hx, hy], [-hx, hy]]
        };
        std::iter::once(&main)
            .chain(&self.outlines)
            .map(|o| {
                o.iter()
                    .map(|p| {
                        let p = turn(*p, self.angle);
                        [self.at[0] + p[0], self.at[1] + p[1]]
                    })
                    .collect()
            })
            .collect()
    }

    /// Lines with a radius that its copper reaches out to: its rim, without any rounding of points.
    #[must_use]
    pub fn lines(&self) -> Vec<([Point; 2], f64)> {
        let place = |p: Point| {
            let p = turn(p, self.angle);
            [self.at[0] + p[0], self.at[1] + p[1]]
        };
        let around = |o: &[Point]| -> Vec<([Point; 2], f64)> {
            (0..o.len())
                .map(|k| ([place(o[k]), place(o[(k + 1) % o.len()])], 0.0))
                .collect()
        };
        let [hx, hy] = self.half;
        let mut out = if self.round {
            let r = hx.min(hy);
            vec![([place([r - hx, r - hy]), place([hx - r, hy - r])], r)]
        } else {
            let r = self.corner;
            let (x, y) = (hx - r, hy - r);
            around(&[[-x, -y], [x, -y], [x, y], [-x, y]])
                .into_iter()
                .map(|(line, _)| (line, r))
                .collect()
        };
        out.extend(self.outlines.iter().flat_map(|o| around(o)));
        out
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

/// Thickness, permittivity and loss of each sheet of a dielectric that says them.
fn sheets_of(layer: &SexP) -> Vec<(f64, f64, f64)> {
    let mut sheets: Vec<(f64, f64, f64)> = Vec::new();
    // `addsublayer` starts another sheet, whose own numbers follow it.
    for item in layer.as_list().into_iter().flatten() {
        let value = item.f64_at(1).filter(|v| *v > 0.0);
        match (item.head(), value) {
            (Some("thickness"), Some(t)) => sheets.push((t, 0.0, 0.0)),
            (Some("epsilon_r"), Some(e)) => {
                if let Some(s) = sheets.last_mut() {
                    s.1 = e;
                }
            }
            (Some("loss_tangent"), Some(l)) => {
                if let Some(s) = sheets.last_mut() {
                    s.2 = l;
                }
            }
            _ => {}
        }
    }
    sheets.retain(|s| s.1 >= 1.0);
    sheets
}

/// The copper layers, and whether the file says how they are stacked.
fn read_layers(root: &SexP) -> (Vec<CopperLayer>, bool) {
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
    let mut spread = (0.0, 0.0, 0.0);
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
                below: None,
            });
            spread = (0.0, 0.0, 0.0);
        } else if let Some(above) = layers.last_mut() {
            // Sheets on top of each other act as capacitors in series.
            for (t, er, tan) in sheets_of(layer) {
                spread = (spread.0 + t, spread.1 + t / er, spread.2 + t * tan);
            }
            if spread.0 > 0.0 && spread.1 > 0.0 {
                above.below = Some(Dielectric {
                    permittivity: spread.0 / spread.1,
                    loss_tangent: spread.2 / spread.0,
                });
            }
        }
        depth += thickness;
    }
    if layers.len() == names.len() && !layers.is_empty() {
        if let Some(last) = layers.last_mut() {
            last.below = None; // solder mask
        }
        let is_own = !is_kicads_default(&layers);
        return (layers, is_own);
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
    let layers = ordered
        .iter()
        .zip(0_u32..)
        .map(|(name, k)| CopperLayer {
            name: (*name).to_string(),
            thickness_mm: COPPER_MM,
            depth_mm: total * f64::from(k) / gaps,
            below: None,
        })
        .collect();
    (layers, false)
}

/// What KiCad writes if nobody entered a stackup: all laminate alike and equally thick. With more
/// than two layers, no board is built that way.
fn is_kicads_default(layers: &[CopperLayer]) -> bool {
    let sheets: Vec<f64> = layers
        .windows(2)
        .map(|l| l[1].depth_mm - l[0].depth_mm - (l[0].thickness_mm + l[1].thickness_mm) / 2.0)
        .collect();
    sheets.len() > 1
        && sheets.iter().all(|t| (t - sheets[0]).abs() < 1e-4)
        && layers[..sheets.len()]
            .iter()
            .all(|l| l.below.is_some_and(|d| (d.permittivity - 4.5).abs() < 1e-9))
}

/// Corners around a circle, or two half circles and what is between them.
fn rounded([hx, hy]: Point, r: f64, count: u32) -> Vec<Point> {
    (0..count)
        .map(|k| {
            let (s, c) = (f64::from(k) * std::f64::consts::TAU / f64::from(count)).sin_cos();
            let side = |k: f64, half: f64| if k < 0.0 { r - half } else { half - r };
            [side(c, hx) + r * c, side(s, hy) + r * s]
        })
        .collect()
}

/// The outline of a hole without copper.
fn read_bore(pad: &SexP, home: (Point, f64)) -> Option<Vec<Point>> {
    if pad.as_list()?.get(2)?.as_atom()? != "np_thru_hole" {
        return None;
    }
    let place = pad.find_child("at")?;
    let sizes: Vec<f64> = pad
        .find_child("drill")?
        .as_list()?
        .iter()
        .filter_map(|d| d.as_atom()?.parse::<f64>().ok())
        .collect();
    let (x, y) = (*sizes.first()?, *sizes.get(1).or(sizes.first())?);
    let moved = turn(point(place)?, home.1);
    let angle = place.f64_at(3).unwrap_or(0.0);
    let ring = || {
        rounded([x / 2.0, y / 2.0], x.min(y) / 2.0, 96)
            .into_iter()
            .map(|p| {
                let p = turn(p, angle);
                [home.0[0] + moved[0] + p[0], home.0[1] + moved[1] + p[1]]
            })
            .collect()
    };
    (x > 0.0 && y > 0.0).then(ring)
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
        corner: child_number(pad, "roundrect_rratio")
            .filter(|_| shape == "roundrect")
            .map_or(0.0, |share| (share * size[0].min(size[1])).max(0.0)),
        round: matches!(shape, "circle" | "oval") || (shape == "custom" && anchor_round),
        hole: pad
            .find_child("drill")
            .and_then(SexP::as_list)
            .into_iter()
            .flatten()
            .filter_map(|d| d.as_atom()?.parse::<f64>().ok())
            .fold(0.0, f64::max),
        die_mm: child_number(pad, "die_length").unwrap_or(0.0).max(0.0),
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

/// The points of a drawn line, arc, rectangle, circle or polygon, closed if the shape is.
fn drawing(node: &SexP) -> Vec<Point> {
    let named = |tag| child_point(node, tag);
    let kind = node.head().unwrap_or_default();
    match kind.split_once('_').map_or("", |(_, k)| k) {
        "line" => named("start").into_iter().chain(named("end")).collect(),
        "arc" => match (named("start"), named("mid"), named("end")) {
            (Some(a), Some(m), Some(b)) => arc_points(a, m, b),
            _ => Vec::new(),
        },
        "rect" => match (named("start"), named("end")) {
            (Some([x0, y0]), Some([x1, y1])) => {
                vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]]
            }
            _ => Vec::new(),
        },
        "circle" => match (named("center"), named("end")) {
            (Some(c), Some(e)) => {
                let r = distance(c, e);
                (0..=48)
                    .map(|k| {
                        let (s, x) = (f64::from(k) * std::f64::consts::TAU / 48.0).sin_cos();
                        [c[0] + r * x, c[1] + r * s]
                    })
                    .collect()
            }
            _ => Vec::new(),
        },
        "poly" => {
            let mut points = outline(node);
            points.extend(points.first().copied());
            points
        }
        _ => Vec::new(),
    }
}

/// The space a footprint takes, turned with it.
fn space_of(footprint: &SexP, home: (Point, f64)) -> Option<[Point; 4]> {
    let mut boxes = [[
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ]; 2];
    let mut grow = |which: usize, [x, y]: Point| {
        let b = &mut boxes[which];
        *b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
    };
    for item in footprint
        .as_list()?
        .iter()
        .filter(|i| i.as_list().is_some())
    {
        if item.head() == Some("pad") {
            let (Some(at), Some(size)) = (child_point(item, "at"), child_point(item, "size"))
            else {
                continue;
            };
            // Pads are turned with the board, the box is turned with the part.
            let turned = item.find_child("at").and_then(|a| a.f64_at(3));
            let across = ((turned.unwrap_or(0.0) - home.1) / 90.0)
                .round()
                .rem_euclid(2.0)
                > 0.5;
            let [w, h] = if across { [size[1], size[0]] } else { size };
            grow(1, [at[0] - w / 2.0, at[1] - h / 2.0]);
            grow(1, [at[0] + w / 2.0, at[1] + h / 2.0]);
        } else if let Some(layer) = child_text(item, "layer") {
            if layer.ends_with(".CrtYd") {
                for p in drawing(item) {
                    grow(0, p);
                }
            }
        }
    }
    let [x0, y0, x1, y1] = boxes.into_iter().find(|b| b[0] < b[2] && b[1] < b[3])?;
    Some([[x0, y0], [x1, y0], [x1, y1], [x0, y1]].map(|p| place_at(p, home)))
}

fn place_at(p: Point, home: (Point, f64)) -> Point {
    let p = turn(p, home.1);
    [home.0[0] + p[0], home.0[1] + p[1]]
}

/// `uuid`, which was called `tstamp` before KiCad 8.
fn id_of(node: &SexP) -> String {
    let id = child_text(node, "uuid").or_else(|| child_text(node, "tstamp"));
    id.unwrap_or_default().to_string()
}

fn is_edge(node: &SexP) -> bool {
    child_text(node, "layer") == Some("Edge.Cuts")
}

/// Change the width of some `segment`s and `arc`s of a board, counted as in [`Track::source`].
/// Nothing else in the text changes.
pub fn set_track_widths(source: &str, widths: &[(usize, f64)]) -> Result<String, CstError> {
    let root = parse_sexpr(source)?;
    let mut changes: Vec<(usize, usize, String)> = root
        .as_list()
        .into_iter()
        .flatten()
        .filter(|n| matches!(n.head(), Some("segment" | "arc")))
        .enumerate()
        .filter_map(|(i, node)| {
            let (_, width) = widths.iter().find(|(k, _)| *k == i)?;
            let span = node.find_child("width")?.as_list()?.get(1)?.span();
            // KiCad keeps whole nanometres.
            let text = format!("{width:.6}");
            let text = text.trim_end_matches('0').trim_end_matches('.');
            Some((span.start, span.end, text.to_string()))
        })
        .collect();
    if changes.len() != widths.len() {
        return Err(CstError::ValidationFailed(
            "some of the tracks are no longer in the file".to_string(),
        ));
    }
    changes.sort_unstable_by_key(|c| std::cmp::Reverse(c.0));
    let mut out = source.to_string();
    for (from, to, text) in changes {
        out.replace_range(from..to, &text);
    }
    Ok(out)
}

/// [`set_track_widths`] in the file itself, with a backup beside the project. Fails if the file is
/// not the one with this hash any more. Gives the path of the backup.
pub fn write_track_widths(
    board: &Path,
    project_root: &Path,
    hash: u64,
    widths: &[(usize, f64)],
) -> Result<PathBuf, CstError> {
    let old = std::fs::read_to_string(board)?;
    if content_hash_fnv64(old.as_bytes()) != hash {
        return Err(CstError::StaleFileHash(board.display().to_string()));
    }
    let new = set_track_widths(&old, widths)?;
    read_layout(&new)?;
    save_with_backup(board, project_root, &old, &new)
}

/// Read the copper of a board.
pub fn read_layout(source: &str) -> Result<BoardLayout, CstError> {
    let root = parse_sexpr(source)?;
    let (layers, has_stackup) = read_layers(&root);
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
    let mut drawn = 0;
    for node in root.as_list().into_iter().flatten() {
        match node.head() {
            Some(kind @ ("segment" | "arc")) => {
                let source = drawn;
                drawn += 1;
                out.track_ids.push(id_of(node));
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
                    source,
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
                out.footprints
                    .extend(space_of(node, home).map(|corners| Footprint {
                        reference: reference.to_string(),
                        id: id_of(node),
                        back: child_text(node, "layer") == Some("B.Cu"),
                        corners,
                    }));
                for line in node.as_list().into_iter().flatten().filter(|n| is_edge(n)) {
                    let points = drawing(line);
                    out.edges
                        .push(points.into_iter().map(|p| place_at(p, home)).collect());
                }
                for pad in node.children_with_head("pad") {
                    out.bores.extend(read_bore(pad, home));
                    out.pads
                        .extend(read_pad(pad, reference, home, &layers, &mut nets));
                }
            }
            Some(kind) if kind.starts_with("gr_") && is_edge(node) => {
                out.edges.push(drawing(node));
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
    out.edges.retain(|e| e.len() > 1);
    out.layers = layers;
    out.has_stackup = has_stackup;
    out.nets = nets.names;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stackup_kicad_starts_with_is_nobodys() {
        let board = |sheets: [f64; 3], er: f64| {
            let mut stack: Vec<String> = Vec::new();
            for (k, name) in ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"].iter().enumerate() {
                stack.push(format!(
                    r#"(layer "{name}" (type "copper") (thickness 0.035))"#
                ));
                if let Some(t) = sheets.get(k) {
                    stack.push(format!(
                        r#"(layer "dielectric {k}" (type "core") (thickness {t}) (material "FR4") (epsilon_r {er}) (loss_tangent 0.02))"#
                    ));
                }
            }
            let stack = stack.concat();
            let text = format!(
                r#"(kicad_pcb (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal)) (setup (stackup {stack})) (net 0 ""))"#
            );
            read_layout(&text).unwrap().has_stackup
        };
        assert!(!board([0.48, 0.48, 0.48], 4.5));
        assert!(board([0.2, 1.1, 0.2], 4.5));
        assert!(board([0.48, 0.48, 0.48], 4.3));
    }

    #[test]
    fn reads_what_the_board_is_made_of() {
        let board = read_layout(
            r#"(kicad_pcb (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (2 "B.Cu" signal))
            (setup (stackup
              (layer "F.Mask" (type "Top Solder Mask") (thickness 0.01) (epsilon_r 3.3))
              (layer "F.Cu" (type "copper") (thickness 0.035))
              (layer "dielectric 1" (type "prepreg") (thickness 0.1) (epsilon_r 4) (loss_tangent 0.02)
                addsublayer (thickness 0.3) (epsilon_r 3) (loss_tangent 0.01))
              (layer "In1.Cu" (type "copper") (thickness 0.0175))
              (layer "dielectric 2" (type "core") (thickness 1))
              (layer "B.Cu" (type "copper") (thickness 0.035))
              (layer "B.Mask" (type "Bottom Solder Mask") (thickness 0.01) (epsilon_r 3.3)))))"#,
        )
        .unwrap();
        assert!(board.has_stackup);
        let first = board.layers[0].below.unwrap();
        assert!((first.permittivity - 0.4 / (0.1 / 4.0 + 0.3 / 3.0)).abs() < 1e-9);
        assert!((first.loss_tangent - 0.0125).abs() < 1e-9);
        assert_eq!((board.layers[1].below, board.layers[2].below), (None, None));
        let gap = board.layers[1].depth_mm - board.layers[0].depth_mm;
        assert!((gap - 0.4 - 0.0175 - 0.00875).abs() < 1e-9);
    }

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
                (gr_line (start 0 0) (end 30 0) (layer "Edge.Cuts"))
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
        // Its size is turned with it, and so is the box around the part.
        let xs = pad.shape()[0].iter().map(|p| p[0]).fold(0.0, f64::max);
        assert!((xs - 11.25).abs() < 1e-9, "{xs}");
        let part = &old.footprints[0];
        let far = part.corners.iter().map(|c| distance(*c, [10.0, 20.0]));
        assert!(part.reference == "U7" && !part.back && far.fold(0.0, f64::max) < 3.0);
        assert_eq!(old.edges, [vec![[0.0, 0.0], [30.0, 0.0]]]);
        // A quarter turn anticlockwise takes (2, 1) to (1, -2), y pointing down.
        assert!(distance(pad.at, [11.0, 18.0]) < 1e-9, "{:?}", pad.at);
        // The pad is turned as well, so it is longer in y.
        assert!(pad.contains([11.0, 18.45], 0.0) && !pad.contains([11.45, 18.0], 0.0));
        // Half a circle of radius 1 comes to nearly π.
        let arc: f64 = old.tracks[1..].iter().map(|t| distance(t.from, t.to)).sum();
        assert!((arc - std::f64::consts::PI).abs() < 0.01, "{arc}");
    }

    #[test]
    fn a_width_changes_and_nothing_else_does() {
        let board = |a: &str, b: &str| {
            format!(
                "(kicad_pcb (layers (0 \"F.Cu\" signal))\n\t(segment (start 0 0) (end 1 0) (width {a}) (layer \"F.Cu\") (net \"A\"))\n\t(arc (start 1 0) (mid 0 1) (end -1 0) (width {b}) (layer \"F.Cu\") (net \"A\")))\n"
            )
        };
        let before = board("0.2", "0.25");
        let last = read_layout(&before).unwrap().tracks.last().unwrap().source;
        assert_eq!(last, 1);
        assert_eq!(
            set_track_widths(&before, &[(1, 0.6)]).unwrap(),
            board("0.2", "0.6")
        );
        assert_eq!(
            set_track_widths(&before, &[(1, 1.0), (0, 0.3)]).unwrap(),
            board("0.3", "1")
        );
        assert!(set_track_widths(&before, &[(2, 1.0)]).is_err());
    }

    #[test]
    fn a_board_is_written_with_a_backup_and_never_over_a_newer_one() {
        let dir = std::env::temp_dir().join(format!("probio-widths-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("b.kicad_pcb");
        let old = r#"(kicad_pcb (layers (0 "F.Cu" signal))
  (segment (start 0 0) (end 5 0) (width 0.25) (layer "F.Cu") (net "A")))"#;
        std::fs::write(&file, old).unwrap();
        let hash = content_hash_fnv64(old.as_bytes());
        let backup = write_track_widths(&file, &dir, hash, &[(0, 0.6)]).unwrap();
        assert_eq!(std::fs::read_to_string(backup).unwrap(), old);
        let new = std::fs::read_to_string(&file).unwrap();
        assert_eq!(new, old.replace("0.25", "0.6"));
        assert!(matches!(
            write_track_widths(&file, &dir, hash, &[(0, 0.8)]),
            Err(CstError::StaleFileHash(_))
        ));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), new);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
