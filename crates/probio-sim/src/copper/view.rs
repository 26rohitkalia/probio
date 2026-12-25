//! What flows through a net as something to draw: values along tracks, and pictures of its zones.

use std::collections::BTreeMap;

use probio_kicad::layout::{BoardLayout, Point};

use super::{NetCopper, NetDrop, Piece};

/// Voltage at both ends of a track, relative to where its net gets its current, and what it carries.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackView {
    pub index: usize,
    pub volts: [f64; 2],
    pub rms: f64,
}

/// A zone of a net on one layer, as rows of square points. NaN where it has no copper.
#[derive(Debug, Clone, PartialEq)]
pub struct ZoneView {
    pub layer: usize,
    pub origin: Point,
    pub pitch: f64,
    pub columns: usize,
    pub rows: usize,
    pub volts: Vec<f64>,
    /// Amps per millimetre of width.
    pub density: Vec<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NetView {
    pub tracks: Vec<TrackView>,
    pub zones: Vec<ZoneView>,
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn whole(v: f64) -> usize {
    v.max(0.0) as usize
}

#[allow(clippy::cast_precision_loss)]
const fn real(n: usize) -> f64 {
    n as f64
}

impl NetCopper {
    /// `finest` is the size of a point in the pictures of the zones, in mm.
    #[must_use]
    pub fn view(&self, drop: &NetDrop, finest: f64) -> NetView {
        let volts = |n: usize| drop.volts.get(n).copied().flatten();
        let mut ends: BTreeMap<usize, [f64; 2]> = BTreeMap::new();
        for (piece, a, b, _) in &self.pieces {
            if let (Piece::Track(i), Some(from), Some(to)) = (piece, volts(*a), volts(*b)) {
                ends.entry(*i).or_insert([from, to])[1] = to;
            }
        }
        let tracks = drop
            .tracks
            .iter()
            .filter_map(|f| {
                Some(TrackView {
                    index: f.index,
                    volts: *ends.get(&f.index)?,
                    rms: f.rms,
                })
            })
            .collect();
        NetView {
            tracks,
            zones: self.zone_views(&drop.volts, finest),
        }
    }

    /// Watts that the average current loses in the zones, by layer and place.
    #[must_use]
    pub fn zone_heat(&self, drop: &NetDrop) -> Vec<(usize, Point, f64)> {
        let mut watts: Vec<f64> = vec![0.0; drop.volts.len()];
        for &(a, b, siemens) in &self.links {
            if let (Some(p), Some(q)) = (drop.volts[a], drop.volts[b]) {
                let half = (p - q) * (p - q) * siemens / 2.0;
                watts[a] += half;
                watts[b] += half;
            }
        }
        // Joined cells share a node.
        let mut cells = vec![0.0_f64; drop.volts.len()];
        for c in &self.cells {
            cells[c.node] += 1.0;
        }
        self.cells
            .iter()
            .filter(|c| watts[c.node] > 0.0)
            .map(|c| (c.layer, c.at, watts[c.node] / cells[c.node]))
            .collect()
    }

    fn zone_views(&self, volts: &[Option<f64>], finest: f64) -> Vec<ZoneView> {
        // What enters and leaves a cell sideways, and up or down. Half of it crosses the middle.
        let mut cell_of = vec![usize::MAX; volts.len()];
        for (i, c) in self.cells.iter().enumerate() {
            cell_of[c.node] = i;
        }
        let mut through = vec![[0.0; 2]; self.cells.len()];
        for &(a, b, siemens) in &self.links {
            let (Some(va), Some(vb)) = (volts[a], volts[b]) else {
                continue;
            };
            let amps = (va - vb) * siemens;
            let (i, j) = (cell_of[a], cell_of[b]);
            let (Some(p), Some(q)) = (self.cells.get(i), self.cells.get(j)) else {
                continue;
            };
            let d = [q.at[0] - p.at[0], q.at[1] - p.at[1]];
            let axis = usize::from(d[1].abs() > d[0].abs());
            for cell in [i, j] {
                through[cell][axis] += amps * d[axis].signum() / 2.0;
            }
        }
        let mut layers: Vec<usize> = self.cells.iter().map(|c| c.layer).collect();
        layers.dedup();
        layers
            .into_iter()
            .filter_map(|layer| {
                let cells = || {
                    self.cells
                        .iter()
                        .enumerate()
                        .filter(move |(_, c)| c.layer == layer)
                };
                let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
                for (_, c) in cells() {
                    for k in 0..2 {
                        low[k] = low[k].min(c.at[k] - c.width / 2.0);
                        high[k] = high[k].max(c.at[k] + c.width / 2.0);
                    }
                }
                let size = [high[0] - low[0], high[1] - low[1]];
                if !(size[0] > 0.0 && size[1] > 0.0) {
                    return None;
                }
                let columns = whole((size[0] / finest - 1e-6).ceil()).max(1);
                let rows = whole((size[1] / finest - 1e-6).ceil()).max(1);
                let mut out = ZoneView {
                    layer,
                    origin: low,
                    pitch: finest,
                    columns,
                    rows,
                    volts: vec![f64::NAN; columns * rows],
                    density: vec![f64::NAN; columns * rows],
                };
                for (i, c) in cells() {
                    let Some(v) = volts[c.node] else { continue };
                    let density = through[i][0].hypot(through[i][1]) / c.width;
                    let range = |k: usize, limit: usize| {
                        let from = whole((c.at[k] - c.width / 2.0 - low[k]) / finest + 1e-6);
                        let to = whole(((c.at[k] + c.width / 2.0 - low[k]) / finest - 1e-6).ceil());
                        from..to.clamp(from + 1, limit.max(from + 1)).min(limit)
                    };
                    for y in range(1, rows) {
                        for x in range(0, columns) {
                            let at = &mut out.density[y * columns + x];
                            // The strongest of the small cells that share a point.
                            if at.is_nan() || density > *at {
                                *at = density;
                                out.volts[y * columns + x] = v;
                            }
                        }
                    }
                }
                Some(out)
            })
            .collect()
    }
}

/// The size of a point that shows a board of this size well enough.
#[must_use]
pub fn point_size(board: &BoardLayout) -> f64 {
    let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    let all = board.fills.iter().flat_map(|f| &f.outline);
    for p in all.chain(board.edges.iter().flatten()) {
        for k in 0..2 {
            low[k] = low[k].min(p[k]);
            high[k] = high[k].max(p[k]);
        }
    }
    let longest = (high[0] - low[0]).max(high[1] - low[1]);
    (longest / real(400)).max(0.1)
}
