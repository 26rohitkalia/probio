//! How warm the board gets: the heat of its parts and tracks, spreading through copper and laminate
//! and leaving to still air from both sides.
//!
//! The board is taken as one thin sheet, which suits it: heat crosses 1.6 mm of laminate far more
//! easily than it leaves to the air. Parts are only as warm as the board under them here.

use probio_kicad::layout::{distance, BoardLayout, Point};

use probio_field::network::Network;

/// Copper and glass-epoxy laminate, in watts per millimetre and kelvin.
const COPPER: f64 = 0.385;
const LAMINATE: f64 = 0.0003;
/// Still air and radiation, from each side, in watts per square millimetre and kelvin.
const AIR: f64 = 1.0e-5;
const MOST: usize = 110;

/// Heat from one place.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub watts: f64,
    /// Where it enters the board: the corners of a part, or the ends of a track.
    pub at: Vec<Point>,
}

/// Warming above the air, as rows of square points. NaN off the board.
#[derive(Debug, Clone, PartialEq)]
pub struct HeatMap {
    pub origin: Point,
    pub pitch: f64,
    pub columns: usize,
    pub rows: usize,
    pub warming_c: Vec<f64>,
}

impl HeatMap {
    /// The warmest point in a box around these places.
    #[must_use]
    pub fn near(&self, at: &[Point]) -> Option<f64> {
        let cells = self.cells(at);
        cells
            .into_iter()
            .map(|i| self.warming_c[i])
            .filter(|w| w.is_finite())
            .fold(None, |a: Option<f64>, b| Some(a.map_or(b, |a| a.max(b))))
    }

    fn cells(&self, at: &[Point]) -> Vec<usize> {
        let span = |k: usize, limit: usize| {
            let low = at.iter().map(|p| p[k]).fold(f64::INFINITY, f64::min);
            let high = at.iter().map(|p| p[k]).fold(f64::NEG_INFINITY, f64::max);
            let cell = |v: f64| whole((v - self.origin[k]) / self.pitch).min(limit - 1);
            cell(low)..=cell(high)
        };
        if at.is_empty() {
            return Vec::new();
        }
        let columns = span(0, self.columns);
        span(1, self.rows)
            .flat_map(|y| columns.clone().map(move |x| (x, y)))
            .map(|(x, y)| y * self.columns + x)
            .collect()
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn whole(v: f64) -> usize {
    v.max(0.0) as usize
}

#[allow(clippy::cast_precision_loss)]
const fn real(n: usize) -> f64 {
    n as f64
}

/// Which points of a grid are inside closed outlines, by the even-odd rule.
struct Scan {
    origin: Point,
    pitch: f64,
    columns: usize,
    rows: usize,
}

impl Scan {
    fn inside(&self, lines: impl Iterator<Item = (Point, Point)>) -> Vec<bool> {
        let mut crossings: Vec<Vec<f64>> = vec![Vec::new(); self.rows];
        for (a, b) in lines {
            let (a, b) = if a[1] < b[1] { (a, b) } else { (b, a) };
            let first = whole(((a[1] - self.origin[1]) / self.pitch - 0.5).ceil());
            for (row, line) in crossings.iter_mut().enumerate().skip(first) {
                let y = self.origin[1] + (real(row) + 0.5) * self.pitch;
                if y >= b[1] {
                    break;
                }
                line.push(a[0] + (b[0] - a[0]) * (y - a[1]) / (b[1] - a[1]));
            }
        }
        let mut out = vec![false; self.columns * self.rows];
        for (row, line) in crossings.iter_mut().enumerate() {
            line.sort_by(f64::total_cmp);
            for pair in line.chunks_exact(2) {
                let cell = |x: f64| {
                    whole(((x - self.origin[0]) / self.pitch - 0.5).ceil()).min(self.columns)
                };
                let (from, to) = (cell(pair[0]), cell(pair[1]));
                if from < to {
                    out[row * self.columns + from..row * self.columns + to].fill(true);
                }
            }
        }
        out
    }
}

/// None if the board has no size, or nothing on it gives off heat.
#[must_use]
pub fn heat_map(board: &BoardLayout, sources: &[Source]) -> Option<HeatMap> {
    if !sources.iter().any(|s| s.watts > 0.0) {
        return None;
    }
    let edge_points = || board.edges.iter().flatten();
    let all: Vec<Point> = if board.edges.is_empty() {
        let fills = board.fills.iter().flat_map(|f| f.outline.iter().copied());
        fills.chain(board.pads.iter().map(|p| p.at)).collect()
    } else {
        edge_points().copied().collect()
    };
    let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in &all {
        for k in 0..2 {
            low[k] = low[k].min(p[k]);
            high[k] = high[k].max(p[k]);
        }
    }
    let size = [high[0] - low[0], high[1] - low[1]];
    if !(size[0] > 1.0 && size[1] > 1.0) {
        return None;
    }
    let pitch = (size[0].max(size[1]) / real(MOST)).max(0.25);
    let columns = whole((size[0] / pitch).ceil()).max(1);
    let rows = whole((size[1] / pitch).ceil()).max(1);
    let scan = |finer: usize| Scan {
        origin: low,
        pitch: pitch / real(finer),
        columns: columns * finer,
        rows: rows * finer,
    };
    let edges = board
        .edges
        .iter()
        .flat_map(|e| e.windows(2).map(|p| (p[0], p[1])));
    let mut on_board = scan(1).inside(edges);
    // An outline that doesn't close leaves nothing inside. Take the whole box then.
    let filled = on_board.iter().filter(|b| **b).count();
    if filled * 5 < on_board.len() {
        on_board.fill(true);
    }

    // Copper over each cell, as millimetres of thickness.
    let mut copper = vec![0.0_f64; columns * rows];
    for (layer, thickness) in board.layers.iter().map(|l| l.thickness_mm).enumerate() {
        const FINER: usize = 3;
        let fine = scan(FINER);
        let mut covered = vec![false; fine.columns * fine.rows];
        for fill in board.fills.iter().filter(|f| f.layer == layer) {
            let next = |k: usize| fill.outline[(k + 1) % fill.outline.len()];
            let lines = (0..fill.outline.len()).map(|k| (fill.outline[k], next(k)));
            for (c, now) in covered.iter_mut().zip(fine.inside(lines)) {
                *c |= now;
            }
        }
        let mut part = vec![0.0_f64; columns * rows];
        for (i, _) in covered.iter().enumerate().filter(|(_, c)| **c) {
            let (x, y) = (i % fine.columns / FINER, i / fine.columns / FINER);
            part[y * columns + x] += 1.0 / real(FINER * FINER);
        }
        for t in board.tracks.iter().filter(|t| t.layer == layer) {
            let length = distance(t.from, t.to);
            let steps = whole((length / pitch * 2.0).ceil()).max(1);
            let share = length * t.width / (pitch * pitch) / real(steps);
            for k in 0..steps {
                let k = (real(k) + 0.5) / real(steps);
                let at = |i: usize| t.from[i] + (t.to[i] - t.from[i]) * k;
                let (x, y) = (
                    whole((at(0) - low[0]) / pitch).min(columns - 1),
                    whole((at(1) - low[1]) / pitch).min(rows - 1),
                );
                part[y * columns + x] += share;
            }
        }
        for (c, p) in copper.iter_mut().zip(part) {
            *c += p.min(1.0) * thickness;
        }
    }

    let depth = board.layers.last().map_or(1.6, |l| l.depth_mm).max(0.4);
    // The air is the first node, which the solver holds at 0.
    let mut node = vec![0; columns * rows];
    let mut places = vec![[low[0] - 1.0, low[1] - 1.0]];
    for i in (0..columns * rows).filter(|&i| on_board[i]) {
        node[i] = places.len();
        places.push([
            low[0] + (real(i % columns) + 0.5) * pitch,
            low[1] + (real(i / columns) + 0.5) * pitch,
        ]);
    }
    let conducts = |i: usize| COPPER * copper[i] + LAMINATE * depth;
    let mut links = Vec::new();
    for i in (0..columns * rows).filter(|&i| on_board[i]) {
        links.push((0, node[i], 2.0 * AIR * pitch * pitch));
        let right = (i % columns + 1 < columns).then_some(i + 1);
        let below = (i + columns < on_board.len()).then_some(i + columns);
        for j in right.into_iter().chain(below).filter(|&j| on_board[j]) {
            let (a, b) = (conducts(i), conducts(j));
            links.push((node[i], node[j], 2.0 * a * b / (a + b)));
        }
    }
    let network = Network::new(&places, &links);
    let mut map = HeatMap {
        origin: low,
        pitch,
        columns,
        rows,
        warming_c: vec![f64::NAN; columns * rows],
    };
    let mut watts = vec![0.0; places.len()];
    for s in sources.iter().filter(|s| s.watts > 0.0) {
        let under: Vec<usize> = map
            .cells(&s.at)
            .into_iter()
            .filter(|&i| on_board[i])
            .collect();
        for &i in &under {
            watts[node[i]] += s.watts / real(under.len());
        }
    }
    let warm = network.solve(&watts, 0);
    for i in (0..columns * rows).filter(|&i| on_board[i]) {
        map.warming_c[i] = warm[node[i]].unwrap_or(0.0);
    }
    Some(map)
}
