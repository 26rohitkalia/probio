//! Impedance of tracks on a board: which nets it matters for, where it is off, and the width that
//! would be right.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::Arc;

use probio_core::signal::PlotData;
use probio_core::Unit;
use probio_field::lines::{Bar, CrossSection, Lines, Material, LIGHT_MM_NS};
use probio_field::vias::Via;
use probio_field::waves::{Foil, Waves};
use probio_kicad::layout::{distance, BoardLayout, Point, Track};
use probio_kicad::SchematicDocument;
use probio_kicad::{figure, About, Assumptions};
use serde::{Deserialize, Serialize};

use super::emission::{nets_on_board, read_wave, sounds_like_a_clock, supplies};
use super::patch::Patch;
use super::planes::whole;
use super::room::room_for;
use super::route::route;
use super::signal_path::{path_of, Element};
use super::switching::LoopVerdict;
use super::trial::FlowMap;
use super::wiring::USUAL_PERMITTIVITY;
use super::BoardCopper;
use crate::checks::effects::Proposal;

/// Solder mask, where the board has some.
const MASK: (f64, Material) = (
    0.02,
    Material {
        permittivity: 3.5,
        loss_tangent: 0.02,
    },
);
const USUAL_LOSS: f64 = 0.02;
/// Board files give permittivity and loss without a frequency.
const KNOWN_AT_GHZ: f64 = 1.0;
/// The opening of a plane around a via is within this of its pad.
const OPENING_MM: f64 = 0.6;
/// Reverse-treated foil, about in the middle of what is common.
pub(super) const USUAL_FOIL: Foil = Foil {
    rz_mm: [4.4e-3, 3.2e-3],
};
/// Very low profile, and standard foil with its teeth.
const FOILS: [Foil; 2] = [
    Foil {
        rz_mm: [2.0e-3, 1.5e-3],
    },
    Foil {
        rz_mm: [8.0e-3, 3.5e-3],
    },
];
/// Tracks are looked at every so far.
const STEP_MM: f64 = 1.0;
/// Ground beside a track counts up to this far, and a partner of a pair.
const BESIDE_MM: f64 = 3.0;
/// Of a fast logic output.
pub const USUAL_EDGE_S: f64 = 1e-9;
/// Inside the output of a chip.
const DRIVER_OHM: f64 = 25.0;
/// What board makers keep to, and what is clearly off.
const CLOSE: f64 = 0.1;
const FAR: f64 = 0.2;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImpedanceQuestion {
    /// The longest fast net if none is named.
    pub net: Option<String>,
    pub target_ohm: Option<f64>,
    pub edge_s: Option<f64>,
    /// Of the net in the last simulation, see [`edge_on`].
    #[serde(skip)]
    pub measured_edge_s: Option<f64>,
    /// What the project says about its nets and the board. What is asked here comes first.
    #[serde(skip)]
    pub given: Assumptions,
}

/// A piece of track with the same impedance all along.
#[derive(Debug, Clone, Serialize)]
pub struct Section {
    pub layer: usize,
    pub layer_name: String,
    pub width: f64,
    pub length_mm: f64,
    /// None where nothing beneath or beside it returns the current.
    pub ohm: Option<f64>,
    /// Its way to the plane.
    pub height_mm: Option<f64>,
    /// Between the two tracks of a pair, where they run together.
    pub gap_mm: Option<f64>,
    pub picoseconds: f64,
    pub at: Point,
}

#[derive(Debug, Clone, Serialize)]
pub struct WidthFix {
    pub text: String,
    pub proposal: Proposal,
    pub width: f64,
    pub layer: usize,
    /// Tracks as counted in the file.
    pub sources: Vec<usize>,
    /// What is in the way, if anything is.
    pub blocked_by: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetChoice {
    pub net: String,
    /// The other half of a pair.
    pub partner: Option<String>,
    pub length_mm: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImpedanceReport {
    pub net: String,
    pub partner: Option<String>,
    pub verdict: LoopVerdict,
    pub headline: String,
    pub because: String,
    pub todo: String,
    /// Asked for, or what its kind of pair needs. Nothing asks for one on other nets.
    pub target_ohm: Option<f64>,
    /// Lowest and highest along it, without stretches too short to notice.
    pub ohm: Option<[f64; 2]>,
    pub length_mm: f64,
    pub picoseconds: f64,
    /// Up to here an edge doesn't notice the impedance.
    pub short_mm: f64,
    pub edge_s: f64,
    pub is_edge_assumed: bool,
    /// Loss at the frequency that the edge reaches, in dB over its length.
    pub loss_db: Option<f64>,
    /// The same with very smooth and with standard foil. Board files don't say which it is.
    pub loss_range_db: Option<[f64; 2]>,
    /// In series at the driver, if nothing else ends the line.
    pub series_ohm: Option<f64>,
    pub sections: Vec<Section>,
    /// Everything on the way, in order. Whoever asks for the report adds it with [`Self::with_path`].
    pub path: Vec<Element>,
    pub fixes: Vec<WidthFix>,
    pub map: Option<FlowMap>,
    pub notes: Vec<String>,
}

impl ImpedanceReport {
    /// With what the net passes from pad to pad. It stays empty where the tracks join no two pads.
    #[must_use]
    pub fn with_path(mut self, doc: &SchematicDocument, copper: &BoardCopper) -> Self {
        self.path = path_of(doc, copper, &self.net).unwrap_or_default();
        self
    }
}

/// Another track, seen from one that it runs along.
pub(super) struct Near {
    pub layer: usize,
    pub width: f64,
    /// Middle to middle along the layers, positive to the right.
    middle: f64,
    /// Edge to edge along the layers, negative where one is above the other.
    beside: f64,
    /// Copper to copper.
    pub apart: f64,
}

/// What a cross-section looks like, in hundredths of a millimetre where it was measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Shape {
    layer: usize,
    above: Option<usize>,
    below: Option<usize>,
    width: i64,
    /// Ground on the same layer, left and right.
    ground: [Option<i64>; 2],
    /// Gap to the partner and its width.
    partner: Option<(i64, i64)>,
    /// From either of the two to ground between them.
    between: Option<i64>,
    /// In place of a partner beside it, one on another layer with no plane between: layer, middle to
    /// middle along the layers, and width.
    across: Option<(usize, i64, i64)>,
}

#[allow(clippy::cast_possible_truncation)]
fn round(mm: f64, steps_per_mm: f64) -> i64 {
    (mm * steps_per_mm).round() as i64
}

#[allow(clippy::cast_precision_loss)]
fn back(n: i64, steps_per_mm: f64) -> f64 {
    n as f64 / steps_per_mm
}

const FINE: f64 = 1000.0;
/// Strips of ground thinner than this are left out of a cross-section.
const THIN_MM: f64 = 0.1;

/// Gaps to ground in steps of 8 %, so that places that differ by nothing much are solved once.
#[allow(clippy::cast_possible_truncation)]
fn gap_class(mm: f64) -> i64 {
    ((mm.max(0.05) / 0.05).ln() / 1.08_f64.ln()).round() as i64
}

#[allow(clippy::cast_precision_loss)]
fn gap_of(class: i64) -> f64 {
    0.05 * 1.08_f64.powf(class as f64)
}

/// Reads cross-sections off a board and solves each kind once.
pub struct Slicer<'a> {
    layout: &'a BoardLayout,
    clearance: f64,
    /// Of the cross-sections, see [`CrossSection::solve_with`].
    pub fineness: f64,
    /// By layer: outlines of ground and supply zones with the box around each.
    quiet: Vec<Vec<(&'a [Point], [Point; 2])>>,
    solved: RefCell<HashMap<Shape, Option<Rc<Lines>>>>,
    waves: RefCell<HashMap<Shape, Option<Arc<Waves>>>>,
    pub(super) vias: RefCell<HashMap<Vec<i64>, Option<Arc<Via>>>>,
}

impl std::fmt::Debug for Slicer<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Slicer").finish_non_exhaustive()
    }
}

/// Where a line through `p` along `d` is inside an outline, as distances from `p`.
fn cuts(outline: &[Point], p: Point, d: Point, out: &mut Vec<f64>) {
    let Some(&end) = outline.last() else {
        return;
    };
    // Distance of each corner from the line.
    let side = |q: Point| d[0] * (q[1] - p[1]) - d[1] * (q[0] - p[0]);
    let mut before = (end, side(end));
    for &q in outline {
        let s = side(q);
        if (s > 0.0) != (before.1 > 0.0) {
            let k = before.1 / (before.1 - s);
            let at = [
                before.0[0] + k * (q[0] - before.0[0]),
                before.0[1] + k * (q[1] - before.0[1]),
            ];
            out.push((at[0] - p[0]) * d[0] + (at[1] - p[1]) * d[1]);
        }
        before = (q, s);
    }
}

impl<'a> Slicer<'a> {
    #[must_use]
    pub fn new(layout: &'a BoardLayout, quiet_nets: &[usize], clearance: f64) -> Self {
        let mut quiet = vec![Vec::new(); layout.layers.len()];
        for f in layout.fills.iter().filter(|f| quiet_nets.contains(&f.net)) {
            let mut frame = [[f64::INFINITY; 2], [f64::NEG_INFINITY; 2]];
            for p in &f.outline {
                for k in 0..2 {
                    frame[0][k] = frame[0][k].min(p[k]);
                    frame[1][k] = frame[1][k].max(p[k]);
                }
            }
            if let Some(layer) = quiet.get_mut(f.layer) {
                layer.push((f.outline.as_slice(), frame));
            }
        }
        Self {
            layout,
            clearance,
            fineness: 1.0,
            quiet,
            solved: RefCell::default(),
            waves: RefCell::default(),
            vias: RefCell::default(),
        }
    }

    /// Stretches of quiet copper across a track, up to `reach` to both sides.
    fn copper_across(&self, layer: usize, p: Point, d: Point, reach: f64) -> Vec<[f64; 2]> {
        let mut out: Vec<[f64; 2]> = Vec::new();
        for (outline, [low, high]) in &self.quiet[layer] {
            if (0..2).any(|k| p[k] + reach < low[k] || p[k] - reach > high[k]) {
                continue;
            }
            let mut ends = Vec::new();
            cuts(outline, p, d, &mut ends);
            ends.sort_by(f64::total_cmp);
            out.extend(
                ends.chunks_exact(2)
                    .map(|c| [c[0].max(-reach), c[1].min(reach)])
                    .filter(|c| c[1] - c[0] > 0.02),
            );
        }
        out.sort_by(|a, b| a[0].total_cmp(&b[0]));
        out
    }

    /// Whether a layer is copper under a track, as far as its field goes.
    fn covers(&self, layer: usize, p: Point, d: Point, half: f64) -> bool {
        self.copper_across(layer, p, d, half + 5.0)
            .iter()
            .any(|c| c[0] <= -half && c[1] >= half)
    }

    /// Between the faces of two copper layers.
    fn between(&self, a: usize, b: usize) -> f64 {
        let (a, b) = (&self.layout.layers[a.min(b)], &self.layout.layers[a.max(b)]);
        let faces = if self.layout.has_stackup {
            (a.thickness_mm + b.thickness_mm) / 2.0
        } else {
            0.0
        };
        (b.depth_mm - a.depth_mm - faces).max(0.02)
    }

    /// The track of another net that runs along this one and is nearest to it, on some layers.
    fn nearest(
        &self,
        t: &Track,
        at: Point,
        net: Option<usize>,
        is_on: impl Fn(usize) -> bool,
    ) -> Option<Near> {
        let long = distance(t.from, t.to).max(1e-9);
        let along = [(t.to[0] - t.from[0]) / long, (t.to[1] - t.from[1]) / long];
        let d = [-along[1], along[0]];
        let mut found: Option<Near> = None;
        for o in self
            .layout
            .tracks
            .iter()
            .filter(|o| Some(o.net) == net && is_on(o.layer))
        {
            let long = distance(o.from, o.to).max(1e-9);
            let way = [(o.to[0] - o.from[0]) / long, (o.to[1] - o.from[1]) / long];
            let slant = way[0] * along[0] + way[1] * along[1];
            if slant.abs() < 0.9 {
                continue;
            }
            // Where the line across this track meets the other.
            let r = [at[0] - o.from[0], at[1] - o.from[1]];
            let k = (r[0] * along[0] + r[1] * along[1]) / slant;
            if !(0.0..=long).contains(&k) {
                continue;
            }
            let hit = [
                o.from[0] + k * way[0] - at[0],
                o.from[1] + k * way[1] - at[1],
            ];
            let middle = hit[0] * d[0] + hit[1] * d[1];
            let beside = middle.abs() - (t.width + o.width) / 2.0;
            let apart = if o.layer == t.layer {
                beside
            } else {
                beside.max(0.0).hypot(self.between(t.layer, o.layer))
            };
            if apart > 0.0 && beside < BESIDE_MM && found.as_ref().map_or(true, |f| apart < f.apart)
            {
                found = Some(Near {
                    layer: o.layer,
                    width: o.width,
                    middle,
                    beside,
                    apart,
                });
            }
        }
        found
    }

    /// The nearest track of another net that runs along this one, on its layer or on one with no plane
    /// between. On another layer something has to return the current of both.
    fn beside_or_across(&self, t: &Track, at: Point, net: usize) -> Option<Near> {
        let same = self.nearest(t, at, Some(net), |l| l == t.layer);
        let is_elsewhere = |o: &Track| o.net == net && o.layer != t.layer;
        if !self.layout.tracks.iter().any(is_elsewhere) {
            return same;
        }
        let bare = self.shape(t, at, None);
        if bare.above.or(bare.below).is_none() {
            return same;
        }
        let room = bare.above.map_or(0, |a| a + 1)..bare.below.unwrap_or(self.layout.layers.len());
        let across = self.nearest(t, at, Some(net), |l| l != t.layer && room.contains(&l));
        match (same, across) {
            (Some(a), Some(b)) => Some(if b.apart < a.apart { b } else { a }),
            (a, b) => a.or(b),
        }
    }

    fn shape(&self, t: &Track, at: Point, partner: Option<usize>) -> Shape {
        let long = distance(t.from, t.to).max(1e-9);
        let along = [(t.to[0] - t.from[0]) / long, (t.to[1] - t.from[1]) / long];
        let d = [-along[1], along[0]];
        let half = t.width / 2.0;
        let layers = self.layout.layers.len();
        // The opening around a via of the net belongs to the via. The track is taken as it is beside it.
        let mut looks = vec![at];
        let is_own = |v: &probio_kicad::layout::Via| {
            v.net == t.net && distance(v.at, at) < v.size / 2.0 + OPENING_MM
        };
        if self.layout.vias.iter().any(is_own) {
            let own = (at[0] - t.from[0]) * along[0] + (at[1] - t.from[1]) * along[1];
            looks.extend(
                (-6..=6)
                    .map(|k| own + 0.2 * f64::from(k))
                    .filter(|mm| (0.0..=long).contains(mm))
                    .map(|mm| [0, 1].map(|a| t.from[a] + mm * along[a])),
            );
        }
        let covered = |k: usize| looks.iter().any(|p| self.covers(k, *p, d, half));
        let above = (0..t.layer).rev().find(|&k| covered(k));
        let below = (t.layer + 1..layers).find(|&k| covered(k));
        let mut ground = [None; 2];
        for c in self.copper_across(t.layer, at, d, half + BESIDE_MM) {
            // Zones keep their distance once they are filled again, also from a track that got wider.
            let is_around = c[0] <= -half && c[1] >= half;
            if c[1] > half && !is_around {
                let gap = gap_class((c[0] - half).max(self.clearance));
                ground[1] = Some(ground[1].map_or(gap, |g: i64| g.min(gap)));
            } else if c[0] < -half && !is_around {
                let gap = gap_class((-c[1] - half).max(self.clearance));
                ground[0] = Some(ground[0].map_or(gap, |g: i64| g.min(gap)));
            }
        }
        let found = self
            .nearest(t, at, partner, |l| l == t.layer)
            .map(|n| (n.beside, round(n.width, FINE), n.middle > 0.0));
        let mut between = None;
        let partner = found.map(|(gap, width, is_right)| {
            // Ground on that side is between the two, if there is room for it. What is beyond the
            // other is of no matter to this one.
            between = ground[usize::from(is_right)]
                .take()
                .filter(|g| gap - 2.0 * gap_of(*g) > THIN_MM);
            // The partner always is to the right.
            if !is_right {
                ground.swap(0, 1);
            }
            (round(gap, FINE), width)
        });
        if partner.is_none() && ground[0] > ground[1] {
            ground.swap(0, 1);
        }
        let mut shape = Shape {
            layer: t.layer,
            above,
            below,
            width: round(t.width, FINE),
            ground,
            partner,
            between,
            across: None,
        };
        // Ground further away than this adds nothing to what a plane does.
        if let Some(h) = self.height(&shape) {
            for g in &mut shape.ground {
                *g = g.filter(|g| gap_of(*g) < 3.0 * h.max(0.1));
            }
        }
        shape
    }

    fn material(&self, upper: usize) -> Material {
        self.layout.layers[upper].below.map_or(
            Material {
                permittivity: USUAL_PERMITTIVITY,
                loss_tangent: USUAL_LOSS,
            },
            |d| Material {
                permittivity: d.permittivity,
                loss_tangent: d.loss_tangent,
            },
        )
    }

    /// The copper and laminate around some tracks: middle, width and net of each.
    fn section(
        &self,
        s: &Shape,
        tracks: &[(usize, [f64; 2])],
        grounds: &[[f64; 2]],
    ) -> CrossSection {
        let n = self.layout.layers.len();
        // Seen from the plane, which is below or else above.
        let is_up = s.below.is_none() && (s.above.is_some() || s.layer == n - 1);
        let (floor, ceiling) = if is_up {
            (s.above, None)
        } else {
            (s.below, s.above.filter(|_| s.below.is_some()))
        };
        // Layers from the floor on, away from it.
        let start = floor.unwrap_or(if is_up { 0 } else { n - 1 });
        let way: Vec<usize> = if is_up {
            (start..n).collect()
        } else {
            (0..=start).rev().collect()
        };
        let thick = |l: usize| self.layout.layers[l].thickness_mm.max(0.005);
        let has_track = |l: usize| tracks.iter().any(|t| t.0 == l);
        let mut y = 0.0;
        let mut bottoms = vec![0.0; n];
        let mut sheets: Vec<(f64, Material)> = Vec::new();
        let mut top = None;
        for w in way.windows(2) {
            let m = self.material(w[0].min(w[1]));
            let gap = self.between(w[0], w[1]);
            y += gap;
            if let Some(s) = sheets
                .last_mut()
                .filter(|s: &&mut (f64, Material)| s.1 == m)
            {
                s.0 = y;
            } else {
                sheets.push((y, m));
            }
            bottoms[w[1]] = y;
            let is_last = Some(w[1]) == ceiling;
            if is_last {
                top = Some(y);
                break;
            }
            if has_track(w[1]) && Some(&w[1]) != way.last() {
                // The laminate above flows around the track.
                y += thick(w[1]);
            }
        }
        let is_outer = has_track(0) || has_track(n - 1);
        let bar = |net: usize, layer: usize, [middle, width]: [f64; 2]| Bar {
            net,
            left: middle - width / 2.0,
            right: middle + width / 2.0,
            bottom: bottoms[layer],
            top: bottoms[layer] + thick(layer),
        };
        let mut bars: Vec<Bar> = tracks
            .iter()
            .enumerate()
            .map(|(i, t)| bar(i + 1, t.0, t.1))
            .collect();
        bars.extend(grounds.iter().map(|g| bar(0, s.layer, *g)));
        CrossSection {
            has_floor: floor.is_some(),
            ceiling: top,
            sheets,
            coat: is_outer.then_some(MASK),
            bars,
        }
    }

    fn height(&self, s: &Shape) -> Option<f64> {
        [s.above, s.below]
            .into_iter()
            .flatten()
            .map(|k| self.between(k, s.layer))
            .reduce(f64::min)
    }

    fn cross_section(&self, s: &Shape) -> CrossSection {
        let width = back(s.width, FINE);
        let mut tracks = vec![(s.layer, [0.0, width])];
        let mut ends = [-width / 2.0, width / 2.0];
        if let Some((gap, other)) = s.partner {
            let (gap, other) = (back(gap, FINE), back(other, FINE));
            tracks.push((s.layer, [width / 2.0 + gap + other / 2.0, other]));
            ends[1] += gap + other;
        } else if let Some((layer, middle, other)) = s.across {
            tracks.push((layer, [back(middle, FINE), back(other, FINE)]));
        }
        let wide = (4.0 * (width + self.height(s).unwrap_or(width))).min(6.0);
        let mut grounds: Vec<[f64; 2]> = s
            .ground
            .iter()
            .zip([-1.0, 1.0])
            .zip(ends)
            .filter_map(|((gap, way), end)| {
                let gap = gap_of((*gap)?);
                Some([end + way * (gap + wide / 2.0), wide])
            })
            .collect();
        if let (Some(clear), Some((gap, _))) = (s.between, s.partner) {
            let gap = back(gap, FINE);
            let strip = gap - 2.0 * gap_of(clear);
            if strip > THIN_MM / 2.0 {
                grounds.push([width / 2.0 + gap / 2.0, strip]);
            }
        }
        self.section(s, &tracks, &grounds)
    }

    /// Impedance of a track, or of the pair where it runs beside its partner.
    pub(super) fn ohm(&self, t: &Track, at: Point, partner: Option<usize>) -> Option<f64> {
        self.solve(&self.beside(t, at, partner, 0.0).0)
            .map(|s| s[0])
    }

    /// How fast a signal runs along a track, in mm/ns.
    pub(super) fn speed(&self, t: &Track, at: Point) -> f64 {
        // Between two planes the laminate alone decides it.
        let along = [t.to[0] - t.from[0], t.to[1] - t.from[1]];
        let long = along[0].hypot(along[1]).max(1e-9);
        let (d, half) = ([-along[1] / long, along[0] / long], t.width / 2.0);
        let is_over = |k: &usize| self.covers(*k, at, d, half);
        let above = (0..t.layer).rev().find(is_over);
        let below = above.and_then(|_| (t.layer + 1..self.layout.layers.len()).find(is_over));
        if let (Some(above), Some(below)) = (above, below) {
            let of = |k: usize| self.material(k).permittivity;
            let all: Vec<f64> = (above..below).map(of).collect();
            let (low, high) = all
                .iter()
                .fold((f64::MAX, f64::MIN), |m, e| (m.0.min(*e), m.1.max(*e)));
            if high < 1.1 * low {
                let sides = [
                    (of(t.layer - 1), self.between(above, t.layer)),
                    (of(t.layer), self.between(t.layer, below)),
                ];
                let near: f64 = sides.iter().map(|s| 1.0 / s.1).sum();
                let mean = sides.iter().map(|s| s.0 / s.1).sum::<f64>() / near;
                return LIGHT_MM_NS / mean.sqrt();
            }
        }
        self.solve(&self.beside(t, at, None, 0.0).0)
            .map_or(LIGHT_MM_NS / (0.7 * USUAL_PERMITTIVITY).sqrt(), |s| s[1])
    }

    /// Impedance and speed, of the pair if it runs beside its partner.
    fn solve(&self, s: &Shape) -> Option<[f64; 2]> {
        let l = self.lines(s)?;
        Some(if s.partner.is_some() || s.across.is_some() {
            l.differential(0, 1)
        } else {
            l.single(0)
        })
    }

    fn lines(&self, s: &Shape) -> Option<Rc<Lines>> {
        if let Some(known) = self.solved.borrow().get(s) {
            return known.clone();
        }
        let found = self.cross_section(s).solve_with(self.fineness).map(Rc::new);
        self.solved.borrow_mut().insert(*s, found.clone());
        found
    }

    /// The nearest track of another net that runs along this one, if the two couple.
    pub(super) fn near(&self, t: &Track, at: Point, other: usize) -> Option<Near> {
        self.beside_or_across(t, at, other).map(|n| Near {
            // In micrometres, so that places that are alike are equal.
            apart: back(round(n.apart, FINE), FINE),
            ..n
        })
    }

    /// The lines of a track and of another along it, if one is named, moved to be `at_least` this
    /// far apart. None without anything that returns their current.
    pub(super) fn beside(
        &self,
        t: &Track,
        at: Point,
        other: Option<usize>,
        at_least: f64,
    ) -> (Shape, Option<Rc<Lines>>) {
        // Distances in steps of 4 %, so that slanted tracks don't need a solution at each place.
        let step = 1.04_f64.ln();
        let in_steps = |mm: f64| 0.05 * (((mm / 0.05).ln() / step).round() * step).exp();
        let across = other
            .and_then(|net| self.beside_or_across(t, at, net))
            .filter(|n| n.layer != t.layer);
        let s = if let Some(near) = across {
            let mut s = self.shape(t, at, None);
            // The other always is to the right.
            if near.middle < 0.0 {
                s.ground.swap(0, 1);
            }
            let clear = near.beside.max(if at_least > 0.0 {
                at_least
            } else {
                near.beside
            });
            let middle = clear + (t.width + near.width) / 2.0;
            // Right above each other, a little to the side changes nothing.
            let middle = if middle < 0.05 { 0.0 } else { in_steps(middle) };
            s.across = Some((near.layer, round(middle, FINE), round(near.width, FINE)));
            s
        } else {
            let mut s = self.shape(t, at, other);
            if let Some((gap, width)) = s.partner {
                let gap = back(gap, FINE).max(at_least);
                s.partner = Some((round(in_steps(gap), FINE), width));
            }
            s
        };
        let lines = self.lines(&s);
        (s, lines)
    }

    /// The same lines over frequency, with reverse-treated foil.
    pub(super) fn waves(&self, s: &Shape) -> Option<Arc<Waves>> {
        if let Some(known) = self.waves.borrow().get(s) {
            return known.clone();
        }
        let section = self.cross_section(s);
        // What laminate and skin change is far less than what the shape does.
        let found = Waves::new(&section, 0.5 * self.fineness, KNOWN_AT_GHZ, USUAL_FOIL);
        let found = found.zip(self.lines(s)).map(|(w, exact)| {
            Arc::new(Waves {
                c: exact.c.clone(),
                l: exact.l.clone(),
                ..w
            })
        });
        self.waves.borrow_mut().insert(*s, found.clone());
        found
    }

    /// The width that has an impedance, everything around it staying as far away as it is.
    fn width_for(&self, s: &Shape, ohm: f64) -> Option<f64> {
        let at = |width: f64| {
            let width = round(width, FINE);
            self.solve(&Shape {
                width,
                // They stay where they are, so they come closer. Zones make way when they are filled again.
                partner: s.partner.map(|p| ((p.0 + s.width - width).max(50), width)),
                ..*s
            })
            .map(|z| z[0])
        };
        // On logarithmic scales it is nearly a line.
        let (thin, wide) = (0.08_f64.ln(), 6.0_f64.ln());
        let mut a = back(s.width, FINE).ln().clamp(thin, wide);
        let mut za = at(a.exp())?.ln();
        let want = ohm.ln();
        let mut b = (a + (za - want) * 1.5).clamp(thin, wide);
        for _ in 0..12 {
            let zb = at(b.exp())?.ln();
            if (zb - want).abs() < 0.003 {
                return Some(b.exp());
            }
            let slope = (zb - za) / (b - a);
            if !slope.is_finite() || slope >= 0.0 {
                return None;
            }
            (a, za) = (b, zb);
            b = (b + (want - zb) / slope).clamp(thin, wide);
        }
        None
    }
}

/// The name of the other half of a pair: `USB_DP` and `USB_DM`, `TX+` and `TX-`, `D_P` and `D_N`.
#[must_use]
pub fn partner_name(net: &str) -> Option<String> {
    let swap = |end: &str, with: &str| net.strip_suffix(end).map(|s| format!("{s}{with}"));
    swap("+", "-")
        .or_else(|| swap("-", "+"))
        .or_else(|| swap("_P", "_N"))
        .or_else(|| swap("_N", "_P"))
        .or_else(|| swap("DP", "DM"))
        .or_else(|| swap("DM", "DP"))
        .or_else(|| swap("CANH", "CANL"))
        .or_else(|| swap("CANL", "CANH"))
        .or_else(|| swap("_p", "_n"))
        .or_else(|| swap("_n", "_p"))
}

/// The fastest edge of a net in a run over time, if it repeats and has points enough.
#[must_use]
pub fn edge_on(plot: &PlotData, net: &str) -> Option<f64> {
    if plot.is_complex || plot.x_unit != Unit::Second {
        return None;
    }
    let y = plot.find_trace(net)?.values.as_real();
    read_wave(&plot.x, &y)?.2
}

/// What the standard of a pair asks for, by its name.
fn usual_target(net: &str) -> f64 {
    let name = net.to_ascii_uppercase();
    let is_usb = name.contains("USB") || name.ends_with("DP") || name.ends_with("DM") || {
        let last = name.rsplit('/').next().unwrap_or(&name);
        last == "D+" || last == "D-"
    };
    if is_usb {
        90.0
    } else if name.contains("CAN") || name.contains("RS485") {
        120.0
    } else {
        100.0
    }
}

struct Net {
    name: String,
    on_board: usize,
    partner: Option<(String, usize)>,
    length_mm: f64,
}

/// Every net with tracks that is no supply, pairs and clocks first, then the longest. Pairs count once.
fn nets_of(doc: &SchematicDocument, layout: &BoardLayout) -> (Vec<Net>, Vec<usize>) {
    let on_board = nets_on_board(doc, layout);
    let quiet_ids = supplies(doc);
    let quiet: Vec<usize> = quiet_ids
        .iter()
        .filter_map(|id| on_board.get(id).copied())
        .collect();
    let mut length = vec![0.0; layout.nets.len()];
    for t in &layout.tracks {
        if let Some(l) = length.get_mut(t.net) {
            *l += distance(t.from, t.to);
        }
    }
    let named: BTreeMap<&str, usize> = doc
        .nets
        .iter()
        .filter_map(|n| Some((n.name.as_str(), *on_board.get(&n.id.0)?)))
        .collect();
    let mut out: Vec<Net> = Vec::new();
    let mut seen: BTreeSet<usize> = BTreeSet::new();
    for (&name, &net) in &named {
        if quiet.contains(&net) || length[net] <= 0.0 || !seen.insert(net) {
            continue;
        }
        let partner = partner_name(name)
            .and_then(|p| Some((named.get(p.as_str()).copied()?, p)))
            .filter(|(n, _)| length[*n] > 0.0 && !quiet.contains(n) && *n != net);
        if let Some((n, _)) = &partner {
            seen.insert(*n);
        }
        out.push(Net {
            name: name.to_string(),
            on_board: net,
            length_mm: partner
                .as_ref()
                .map_or(length[net], |(n, _)| length[net].max(length[*n])),
            partner: partner.map(|(n, p)| (p, n)),
        });
    }
    out.sort_by(|a, b| {
        let first = |n: &Net| (n.partner.is_some(), sounds_like_a_clock(&n.name));
        first(b)
            .cmp(&first(a))
            .then(b.length_mm.total_cmp(&a.length_mm))
    });
    (out, quiet)
}

/// The nets that can be asked about: pairs and clocks first, then by length.
#[must_use]
pub fn choices(doc: &SchematicDocument, copper: &BoardCopper) -> Vec<NetChoice> {
    nets_of(doc, &copper.layout)
        .0
        .into_iter()
        .map(|n| NetChoice {
            net: n.name,
            partner: n.partner.map(|p| p.0),
            length_mm: n.length_mm,
        })
        .collect()
}

/// To the next of the values that resistors come in.
fn e24(ohm: f64) -> f64 {
    const STEPS: [f64; 25] = [
        1.0, 1.1, 1.2, 1.3, 1.5, 1.6, 1.8, 2.0, 2.2, 2.4, 2.7, 3.0, 3.3, 3.6, 3.9, 4.3, 4.7, 5.1,
        5.6, 6.2, 6.8, 7.5, 8.2, 9.1, 10.0,
    ];
    let decade = 10_f64.powf(ohm.log10().floor());
    STEPS
        .iter()
        .map(|s| s * decade)
        .min_by(|a, b| (a - ohm).abs().total_cmp(&(b - ohm).abs()))
        .unwrap_or(ohm)
}

/// One track of the net, seen at one of its places.
struct Look {
    track: usize,
    shape: Shape,
    at: Point,
    mm: f64,
}

fn looks(slicer: &Slicer, layout: &BoardLayout, net: usize, partner: Option<usize>) -> Vec<Look> {
    let mut out = Vec::new();
    for (track, t) in layout
        .tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| t.net == net)
    {
        let long = distance(t.from, t.to);
        if long < 1e-6 {
            continue;
        }
        let n = u32::try_from(whole((long / STEP_MM).ceil()).max(1)).unwrap_or(1);
        for i in 0..n {
            let k = (f64::from(i) + 0.5) / f64::from(n);
            let at = [
                t.from[0] + k * (t.to[0] - t.from[0]),
                t.from[1] + k * (t.to[1] - t.from[1]),
            ];
            out.push(Look {
                track,
                shape: slicer.shape(t, at, partner),
                at,
                mm: long / f64::from(n),
            });
        }
    }
    out
}

/// Judge the impedance of a net.
///
/// # Errors
/// If there is no such net with tracks, or a figure makes no sense.
#[allow(clippy::too_many_lines)]
pub fn judge(
    doc: &SchematicDocument,
    copper: &BoardCopper,
    question: &ImpedanceQuestion,
) -> Result<ImpedanceReport, String> {
    if [question.target_ohm, question.edge_s]
        .iter()
        .flatten()
        .any(|v| !(v.is_finite() && *v > 0.0))
    {
        return Err("The impedance and the rise time must be above zero".into());
    }
    let layout = &copper.layout;
    let (nets, quiet) = nets_of(doc, layout);
    let is =
        |n: &&Net, name: &str| n.name == name || n.partner.as_ref().is_some_and(|p| p.0 == name);
    let net = match &question.net {
        Some(name) => nets
            .iter()
            .find(|n| is(n, name))
            .ok_or_else(|| format!("{name} has no tracks on the board"))?,
        None => nets.first().ok_or("The board has no tracks")?,
    };
    let partner = net.partner.as_ref().map(|p| p.1);
    let is_pair = partner.is_some();
    let said = |figure: &str| {
        let of = |net: &str| question.given.number(About::Net(net), figure);
        of(&net.name).or_else(|| of(&net.partner.as_ref()?.0))
    };
    let asked = [Some(net.on_board), partner]
        .into_iter()
        .flatten()
        .filter_map(|n| copper.asked.get(&n))
        .find_map(|a| Some((a.of(is_pair)?, a.class.as_str())));
    let told = question.target_ohm.or_else(|| said(figure::OHMS));
    let target = told
        .or(asked.map(|a| a.0))
        .or_else(|| is_pair.then(|| usual_target(&net.name)));
    let known_edge = question
        .edge_s
        .or_else(|| said(figure::RISE_SECONDS))
        .or(question.measured_edge_s);
    let edge_s = known_edge.unwrap_or(USUAL_EDGE_S);
    let slicer = Slicer::new(layout, &quiet, copper.clearance_mm);
    let looks = looks(&slicer, layout, net.on_board, partner);

    // Half of a pair on its own counts as if the other were far away.
    let of_look = |l: &Look| -> Option<[f64; 2]> {
        let z = slicer.solve(&l.shape)?;
        let is_alone = is_pair && l.shape.partner.is_none();
        Some([if is_alone { 2.0 * z[0] } else { z[0] }, z[1]])
    };
    // Without a target, places are compared with the net as a whole.
    let mean = {
        let all = looks.iter().filter_map(|l| Some((l.mm, of_look(l)?[0])));
        let (mm, sum) = all.fold((0.0, 0.0), |m, (mm, z)| (m.0 + mm, m.1 + mm * z));
        (mm > 0.0).then_some(sum / mm)
    };
    let around = target.or(mean).unwrap_or(50.0);
    let usual_speed = LIGHT_MM_NS / (0.7 * USUAL_PERMITTIVITY).sqrt();
    let mut sections: Vec<Section> = Vec::new();
    let mut places = Vec::new();
    for l in &looks {
        let z = of_look(l);
        let ohm = z.map(|z| z[0]);
        let ps = l.mm / z.map_or(usual_speed, |z| z[1]) * 1e3;
        let width = layout.tracks[l.track].width;
        // An endless impedance is shown like the worst there is.
        let off = ohm.map_or(around, |z| (z - around).abs().min(around));
        places.push((l.shape.layer, l.at, (width / 2.0).max(0.3), off));
        let gap_mm = l.shape.partner.map(|p| back(p.0, FINE));
        match sections.iter_mut().find(|s| {
            let same = match (s.ohm, ohm) {
                (Some(a), Some(b)) => (a / b - 1.0).abs() < 0.03,
                (a, b) => a.is_none() && b.is_none(),
            };
            same && s.layer == l.shape.layer
                && (s.width - width).abs() < 1e-6
                && s.gap_mm.is_some() == gap_mm.is_some()
        }) {
            Some(s) => {
                s.length_mm += l.mm;
                s.picoseconds += ps;
            }
            None => sections.push(Section {
                layer: l.shape.layer,
                layer_name: layout.layers[l.shape.layer].name.clone(),
                width,
                length_mm: l.mm,
                ohm,
                height_mm: slicer.height(&l.shape),
                gap_mm,
                picoseconds: ps,
                at: l.at,
            }),
        }
    }
    sections.sort_by(|a, b| b.length_mm.total_cmp(&a.length_mm));
    let all_mm: f64 = sections.iter().map(|s| s.length_mm).sum();
    // Of a net that branches, its longest way.
    let way = route(layout, net.on_board, &[]);
    let length_mm = way.as_ref().map_or(all_mm, |w| w.mm().min(all_mm));
    let picoseconds: f64 =
        sections.iter().map(|s| s.picoseconds).sum::<f64>() * length_mm / all_mm.max(1e-9);
    let speed = length_mm / picoseconds.max(1e-9) * 1e3;
    // There and back within a third of the edge.
    let short_mm = edge_s * 1e9 * speed / 6.0;
    // Shorter than this, a step in impedance doesn't show.
    let notable: Vec<&Section> = sections
        .iter()
        .filter(|s| s.length_mm > short_mm / 3.0 || s.length_mm > 0.2 * length_mm)
        .collect();
    let known = || notable.iter().filter_map(|s| s.ohm);
    let ohm = known().next().map(|_| {
        [
            known().fold(f64::INFINITY, f64::min),
            known().fold(0.0, f64::max),
        ]
    });
    let without: f64 = notable
        .iter()
        .filter(|s| s.ohm.is_none())
        .map(|s| s.length_mm)
        .sum();
    let off = known()
        .map(|z| (z / around - 1.0).abs())
        .fold(0.0, f64::max);
    let is_short = length_mm <= short_mm;
    let is_guess = !layout.has_stackup && layout.layers.len() > 2;

    let fixes = match target {
        Some(ohm) if off > CLOSE / 2.0 && !is_short => {
            widths(&slicer, layout, &looks, partner, ohm, copper.clearance_mm)
        }
        _ => Vec::new(),
    };
    let waves = looks
        .iter()
        .max_by(|a, b| a.mm.total_cmp(&b.mm))
        .and_then(|l| slicer.waves(&l.shape));
    let loss_of = |foil: Foil| {
        let waves = Waves {
            foil,
            ..waves.as_deref()?.clone()
        };
        Some(waves.wave(0.35 / (edge_s * 1e9))[0] * length_mm)
    };
    let loss_db = loss_of(USUAL_FOIL);
    let loss_range_db = loss_of(FOILS[0])
        .zip(loss_of(FOILS[1]))
        .map(|(a, b)| [a, b]);
    let series_ohm = ohm
        .filter(|_| !is_pair && !is_short)
        .map(|z| (z[0] + z[1]) / 2.0 - DRIVER_OHM)
        .filter(|r| *r >= 5.0)
        .map(e24);

    let name = net
        .partner
        .as_ref()
        .map_or_else(|| net.name.clone(), |p| format!("{} and {}", net.name, p.0));
    let is_wanted = target.is_some() || sounds_like_a_clock(&net.name);
    let verdict = if is_short {
        LoopVerdict::Good
    } else if without > 0.0 {
        if is_wanted {
            LoopVerdict::Bad
        } else {
            LoopVerdict::Risky
        }
    } else if ohm.is_none() {
        LoopVerdict::Open
    } else if target.is_none() {
        // Any impedance does, but the line wants an end that fits it.
        if series_ohm.is_some() {
            LoopVerdict::Risky
        } else {
            LoopVerdict::Good
        }
    } else if off <= CLOSE {
        LoopVerdict::Good
    } else if off <= FAR || is_guess {
        // Where the heights are a guess, this may be wrong either way.
        LoopVerdict::Risky
    } else {
        LoopVerdict::Bad
    };
    let range = ohm.map_or_else(String::new, |[a, b]| {
        if b - a < 1.5 {
            format!("{a:.0} Ω")
        } else {
            format!("{a:.0} to {b:.0} Ω")
        }
    });
    let edge = format!("{:.1} ns", edge_s * 1e9);
    let have = if is_pair { "have" } else { "has" };
    let headline = if is_short {
        format!("{name} {} short enough", if is_pair { "are" } else { "is" })
    } else if without > 0.0 {
        format!("{name} {have} no plane along the route")
    } else {
        match (verdict, target) {
            (LoopVerdict::Good, _) => format!("{name} {have} {range}"),
            (_, Some(ohm)) if is_guess => format!("{name} may have {range}, not {ohm:.0} Ω"),
            (_, Some(ohm)) => format!("{name} {have} {range}, not {ohm:.0} Ω"),
            (_, None) => format!("{name} may ring"),
        }
    };
    let slow_ns = length_mm / speed.max(1e-9) * 6.0;
    let mut because = if is_short {
        format!("At {length_mm:.0} mm its impedance is not critical. With edges of {edge} it is from about {short_mm:.0} mm.")
    } else {
        format!("With edges of {edge}, tracks longer than about {short_mm:.0} mm reflect at impedance changes. This one is {length_mm:.0} mm.")
    };
    if without > 0.0 && !is_short {
        let _ = write!(because, " {without:.0} mm have no nearby return path.");
    } else if target.is_none() && !is_short && !range.is_empty() {
        let _ = write!(because, " It is a line of {range}.");
    }
    if !is_short {
        let _ = write!(
            because,
            " It is not critical with edges slower than {slow_ns:.1} ns."
        );
    }
    let todo = if is_short || verdict == LoopVerdict::Good {
        String::new()
    } else if without > 0.0 {
        "Add ground beneath the entire route.".into()
    } else if is_guess && target.is_some() {
        "Enter the stackup in KiCad first (Board Setup, Physical Stackup): the layer heights are assumed without it.".into()
    } else if let Some(f) = fixes.first().filter(|f| f.blocked_by.is_none()) {
        format!("{}.", f.text)
    } else if let Some(r) = series_ohm {
        format!("If the line has no termination, add about {r:.0} Ω in series at its driver.")
    } else {
        String::new()
    };
    let mut notes = notes(layout, is_guess, is_pair, known_edge.is_none());
    if let (None, Some((ohm, class))) = (told, asked) {
        notes.insert(
            0,
            format!("Target of {ohm:.0} Ω from its net class {class}."),
        );
    }
    if all_mm > length_mm + 1.0 {
        notes.insert(0, format!("It branches. Its longest way is {length_mm:.0} mm of {all_mm:.0} mm of track, and that is evaluated here."));
    }
    Ok(ImpedanceReport {
        net: net.name.clone(),
        partner: net.partner.as_ref().map(|p| p.0.clone()),
        verdict,
        headline,
        because,
        todo,
        target_ohm: target,
        ohm,
        length_mm,
        picoseconds,
        short_mm,
        edge_s,
        is_edge_assumed: known_edge.is_none(),
        loss_db,
        loss_range_db,
        series_ohm,
        fixes,
        map: (!places.is_empty()).then(|| FlowMap::of_places(layout, &places)),
        notes,
        sections,
        path: Vec::new(),
    })
}

fn notes(
    layout: &BoardLayout,
    is_guess: bool,
    is_pair: bool,
    is_edge_assumed: bool,
) -> Vec<String> {
    let mut out = Vec::new();
    if is_guess {
        out.push("The board file has no stackup of its own, so equal layer spacing is assumed. On a real board the outer ones are much closer to their planes.".to_string());
    } else if !layout.has_stackup {
        out.push(format!("The board file has no stackup. Laminate of {USUAL_PERMITTIVITY} and 35 µm copper are assumed."));
    }
    if !layout.unfilled.is_empty() {
        out.push("Some zones are not filled. Fill them in KiCad (B) and save. Unfilled zones are not included.".into());
    }
    if is_edge_assumed {
        out.push("A rise time of 1 ns is assumed, that of a fast logic output.".into());
    }
    if is_pair {
        out.push("For a pair, the differential impedance is given. Where the tracks separate, each is treated as single-ended.".into());
    }
    out.push("Solved from the cross-section with 20 µm of solder mask on the outer layers. Etching and laminate tolerances change it by up to 10 %.".into());
    out
}

/// A width for each layer on which the net is off.
fn widths(
    slicer: &Slicer,
    layout: &BoardLayout,
    looks: &[Look],
    partner: Option<usize>,
    target: f64,
    clearance_mm: f64,
) -> Vec<WidthFix> {
    // On each layer, the cross-section that most of it has.
    let mut by_layer: BTreeMap<usize, HashMap<Shape, f64>> = BTreeMap::new();
    for l in looks
        .iter()
        .filter(|l| l.shape.partner.is_some() == partner.is_some())
    {
        *by_layer
            .entry(l.shape.layer)
            .or_default()
            .entry(l.shape)
            .or_default() += l.mm;
    }
    let mut out: Vec<(f64, WidthFix)> = Vec::new();
    for (layer, shapes) in by_layer {
        let whole: f64 = shapes.values().sum();
        let Some((shape, _)) = shapes
            .into_iter()
            .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.width.cmp(&a.0.width)))
        else {
            continue;
        };
        let now = slicer.solve(&shape).map(|z| z[0]);
        if now.map_or(true, |z| (z / target - 1.0).abs() < CLOSE / 2.0) {
            continue;
        }
        let Some(width) = slicer.width_for(&shape, target) else {
            continue;
        };
        let width = (width * 100.0).round() / 100.0;
        let net = looks.first().map(|l| layout.tracks[l.track].net);
        let tracks: Vec<usize> = (0..layout.tracks.len())
            .filter(|&i| {
                let t = &layout.tracks[i];
                t.layer == layer && (Some(t.net) == net || Some(t.net) == partner)
            })
            .collect();
        let own: Vec<usize> = tracks
            .iter()
            .copied()
            .filter(|&i| Some(layout.tracks[i].net) == net)
            .collect();
        let blocked_by = room_for(layout, &own, clearance_mm)
            .filter(|r| r.width + 1e-6 < width)
            .map(|r| r.beside)
            .or_else(|| {
                // The two of a pair stay where they are, and grow towards each other.
                let (gap, _) = shape.partner?;
                let left = back(gap, FINE) + back(shape.width, FINE) - width;
                (left + 1e-6 < clearance_mm).then(|| "the other of the two".to_string())
            });
        let mut sources: Vec<usize> = tracks.iter().map(|&i| layout.tracks[i].source).collect();
        sources.sort_unstable();
        sources.dedup();
        out.push((
            whole,
            WidthFix {
                proposal: Proposal::Copper {
                    patch: Patch::widths(layout, &tracks, width),
                    adds: Vec::new(),
                },
                text: format!(
                    "Make {} {width:.2} mm wide on {} for {target:.0} Ω",
                    if partner.is_some() { "both" } else { "it" },
                    layout.layers[layer].name
                ),
                width,
                layer,
                sources,
                blocked_by,
            },
        ));
    }
    out.sort_by(|a, b| b.0.total_cmp(&a.0));
    out.into_iter().map(|f| f.1).collect()
}
