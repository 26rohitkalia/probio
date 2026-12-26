//! How warm the board gets: the heat of its parts and of the current in its copper, spreading through
//! every layer, the laminate between them and the vias, and leaving to still air from both sides.
//!
//! Each layer is a sheet of squares. Copper gets warmer the more it resists and resists more the
//! warmer it gets, and warm surfaces shed more heat, so both are worked out together. A track is
//! narrower than a square: what it is warmer than its surroundings follows from how heat spreads
//! from a strip into the laminate.

use std::f64::consts::PI;

use probio_kicad::layout::{distance, BoardLayout, Point};
use probio_kicad::schematic::is_ground_name;

use probio_field::network::Network;

use super::{track_ohms, PLATING_MM, RHO_MM};

/// In watts per millimetre and kelvin: copper, solder, and FR-4 along and through the board. From
/// Shen, Wang and Blaabjerg, “Thermal Modeling and Design Optimization of PCB Vias and Pads”, 2018.
const COPPER: f64 = 0.393;
const SOLDER: f64 = 0.0573;
const ALONG: f64 = 0.000_81;
const THROUGH: f64 = 0.000_29;
/// What copper resists more for each kelvin.
const PER_KELVIN: f64 = 0.003_9;
/// Copper is taken for its resistance at 25 °C.
const REFERENCE_C: f64 = 25.0;
/// Air around a board, if nobody says.
pub const AIR_C: f64 = 25.0;
/// Squares along the longer side, and in all layers together.
const MOST: usize = 110;
const MOST_NODES: usize = 30_000;
/// The same for the closer look at a part, and how many parts get one.
const MOST_IN_WINDOW: usize = 12_000;
const CLOSER: usize = 4;
/// Most of them when the board is followed in time.
const MOST_IN_TIME: usize = 8_000;
/// Joules per kelvin and cubic millimetre of copper and of FR-4.
const COPPER_STORES: f64 = 3.45e-3;
const FR4_STORES: f64 = 2.05e-3;
/// The first step in seconds, how many of one length, and how much longer the next ones are.
const FIRST_STEP_S: f64 = 2e-3;
const STEPS: usize = 5;
const LONGER: f64 = 2.5;
/// Between a track and the zone around it.
const USUAL_GAP_MM: f64 = 0.25;
/// Nothing on a board survives more. It would go on for ever where a track melts.
const MELTS_C: f64 = 500.0;
const ROUNDS: usize = 25;
/// The edge of a window is held by a link much better than any other.
const HOLDS: f64 = 10.0;

/// Heat of a part.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub watts: f64,
    /// Where it enters the board: outlines of its pads, or if it has none, of the part.
    pub at: Vec<Vec<Point>>,
    pub layer: usize,
    /// Joules its body takes for each kelvin. Only counts when it is followed in time.
    pub stores: f64,
}

impl Source {
    /// Heat of a part on the board, entering at its pads. None if it is not on the board.
    #[must_use]
    pub fn of_part(board: &BoardLayout, part: &str, watts: f64) -> Option<Self> {
        let place = board.footprints.iter().find(|f| f.reference == part)?;
        let pads: Vec<_> = board
            .pads
            .iter()
            .filter(|p| p.reference == part)
            .map(|p| {
                let is_ground = p.net.is_some_and(|n| is_ground_name(&board.nets[n]));
                (p.shape().concat(), is_ground)
            })
            .collect();
        let last = board.layers.len().saturating_sub(1);
        Some(Self {
            watts,
            at: if pads.is_empty() {
                vec![place.corners.to_vec()]
            } else {
                seat(pads)
            },
            layer: if place.back { last } else { 0 },
            stores: 0.0,
        })
    }
}

/// Where the heat of a part leaves it: through all pads by their size. In the smallest packages, up
/// to six leads and no large pad, the chip sits on the lead that is its ground, so half of the heat
/// goes there. An outline that takes more is there more often.
#[must_use]
pub fn seat(pads: Vec<(Vec<Point>, bool)>) -> Vec<Vec<Point>> {
    let area = |ground: bool| -> f64 {
        let of = pads.iter().filter(|p| p.1 == ground);
        of.map(|p| area_of(&p.0)).sum()
    };
    let (ground, rest) = (area(true), area(false));
    let largest = pads.iter().map(|p| area_of(&p.0)).fold(0.0, f64::max);
    let is_chip = (5..=6).contains(&pads.len()) && ground > 0.0 && largest < 2.0 * ground;
    let more = if is_chip {
        whole((rest / ground).round()).clamp(1, 60)
    } else {
        1
    };
    pads.into_iter()
        .flat_map(|(shape, is_ground)| vec![shape; if is_ground { more } else { 1 }])
        .collect()
}

/// What is around the board.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Air {
    /// Still, at so many °C.
    Still(f64),
    /// Takes this much, in watts per square metre and kelvin, from each side.
    Fixed(f64),
}

/// Where heat comes from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Heat {
    pub parts: Vec<Source>,
    /// RMS current in tracks and vias, by index.
    pub tracks: Vec<(usize, f64)>,
    pub vias: Vec<(usize, f64)>,
    /// Watts of zones in places on layers.
    pub zones: Vec<(usize, Point, f64)>,
}

/// How warm everything is, above the air.
#[derive(Debug, Clone, PartialEq)]
pub struct Warmth {
    /// The warmer of both outsides.
    pub map: HeatMap,
    /// By layer.
    pub layers: Vec<HeatMap>,
    /// The board under the warmest pad of each part.
    pub parts: Vec<f64>,
    /// Tracks and vias at their warmest, by index.
    pub tracks: Vec<(usize, f64)>,
    pub vias: Vec<(usize, f64)>,
    /// Lost in copper, at the temperature it has.
    pub copper_watts: f64,
    pub watts: f64,
}

impl Heat {
    /// All of it, so many times stronger.
    #[must_use]
    pub fn times(&self, by: f64) -> Self {
        let mut out = self.clone();
        out.parts.iter_mut().for_each(|p| p.watts *= by);
        out.zones.iter_mut().for_each(|z| z.2 *= by);
        for t in out.tracks.iter_mut().chain(&mut out.vias) {
            t.1 *= by.sqrt();
        }
        out
    }
}

impl Warmth {
    #[must_use]
    pub fn track(&self, index: usize) -> Option<f64> {
        self.tracks.iter().find(|t| t.0 == index).map(|t| t.1)
    }

    #[must_use]
    pub fn hottest_track(&self) -> Option<(usize, f64)> {
        self.tracks
            .iter()
            .copied()
            .max_by(|a, b| a.1.total_cmp(&b.1))
    }
}

/// How a board warms from the moment its heat is turned on, in degrees above the air.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rise {
    pub seconds: Vec<f64>,
    /// By part, as in the heat it was solved for.
    pub parts: Vec<Course>,
    /// Tracks by index.
    pub tracks: Vec<(usize, Course)>,
}

/// One place: how warm it is at each moment, and where it settles.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Course {
    pub warming_c: Vec<f64>,
    pub end_c: f64,
}

impl Rise {
    /// Between two moments, by their logarithm. Before the first one, it grows as the time.
    #[must_use]
    pub fn at(&self, of: &Course, t: f64) -> f64 {
        let k = self.seconds.partition_point(|s| *s < t);
        match (k, self.seconds.get(k)) {
            (_, None) => of.end_c,
            (0, Some(&first)) => of.warming_c[0] * (t / first).max(0.0),
            (_, Some(&after)) => {
                let before = self.seconds[k - 1];
                let share = (t / before).ln() / (after / before).ln();
                of.warming_c[k - 1] + (of.warming_c[k] - of.warming_c[k - 1]) * share
            }
        }
    }

    /// When so many degrees are reached.
    #[must_use]
    pub fn when(&self, of: &Course, degrees: f64) -> Option<f64> {
        if degrees <= 0.0 {
            return Some(0.0);
        }
        let k = of.warming_c.iter().position(|c| *c >= degrees)?;
        if k == 0 {
            return Some(self.seconds[0] * degrees / of.warming_c[0]);
        }
        let (a, b) = (of.warming_c[k - 1], of.warming_c[k]);
        let share = (degrees - a) / (b - a).max(1e-12);
        Some(self.seconds[k - 1] * (self.seconds[k] / self.seconds[k - 1]).powf(share))
    }

    /// The highest point once pulses of `on` seconds have come every `period` seconds for long. The
    /// board is linear here, so every pulse is a step up and one down.
    #[must_use]
    pub fn peak(&self, of: &Course, on: f64, period: f64) -> f64 {
        const ONE_BY_ONE: u32 = 300;
        let sum: f64 = (0..ONE_BY_ONE)
            .map(|n| f64::from(n) * period)
            .map(|from| self.at(of, from + on) - self.at(of, from))
            .sum();
        // Those long ago count by their mean.
        let ago = f64::from(ONE_BY_ONE) * period - (period - on) / 2.0;
        sum + on / period * (of.end_c - self.at(of, ago)).max(0.0)
    }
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

    /// Between the middles of the squares around it.
    fn at(&self, p: Point) -> f64 {
        let place = |k: usize, count: usize| {
            let v = ((p[k] - self.origin[k]) / self.pitch - 0.5).clamp(0.0, real(count - 1));
            let first = whole(v).min(count.saturating_sub(2));
            (first, v - real(first))
        };
        let ((x, fx), (y, fy)) = (place(0, self.columns), place(1, self.rows));
        let (mut sum, mut weight) = (0.0, 0.0);
        for (dx, dy, w) in [
            (0, 0, (1.0 - fx) * (1.0 - fy)),
            (1, 0, fx * (1.0 - fy)),
            (0, 1, (1.0 - fx) * fy),
            (1, 1, fx * fy),
        ] {
            let (x, y) = ((x + dx).min(self.columns - 1), (y + dy).min(self.rows - 1));
            let v = self.warming_c[y * self.columns + x];
            if v.is_finite() {
                sum += (w + 1e-9) * v;
                weight += w + 1e-9;
            }
        }
        if weight > 0.0 {
            sum / weight
        } else {
            0.0
        }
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

/// What a square millimetre of one side gives off, in watts per kelvin, when it is so much warmer
/// than still air: natural convection along a plate of this length, and radiation.
fn sheds(warming: f64, air_c: f64, length_mm: f64) -> f64 {
    const EMITS: f64 = 0.9 * 5.67e-8;
    let warming = warming.clamp(1.0, MELTS_C);
    let (air, board) = (air_c + 273.15, air_c + 273.15 + warming);
    let shines = EMITS * (board * board + air * air) * (board + air);
    let rises = 1.42 * (warming / (length_mm / 1000.0).clamp(0.03, 0.3)).powf(0.25);
    (shines + rises) * 1e-6
}

/// One side of a layer: how deep the laminate is, and whether a sheet of copper ends it.
type Side = (f64, bool);

/// What laminate at the side of a layer takes from a warmth that comes and goes along the layer with
/// so many radians per millimetre, in watts per square millimetre and kelvin.
fn takes(wave: f64, (depth, is_copper): Side) -> f64 {
    let t = (wave * depth * (ALONG / THROUGH).sqrt()).tanh().max(1e-12);
    (ALONG * THROUGH).sqrt() * wave * if is_copper { 1.0 / t } else { t }
}

/// Kelvins that a strip of this width is warmer than the square of the grid it crosses, for each
/// watt per millimetre of its length. It is how warm the strip truly is, less how warm the same
/// heat makes one row of a grid, both as sums of waves.
fn strip_over_square(width: f64, pitch: f64, sides: &[Side]) -> f64 {
    // What the air takes. It only matters to waves much longer than a square.
    const TO_AIR: f64 = 2.0e-5;
    const STEPS: u32 = 300;
    let sum = |most: f64, of: &dyn Fn(f64) -> f64| {
        let least = 1e-4_f64;
        let step = (most / least).ln() / f64::from(STEPS);
        let waves = (0..STEPS).map(|k| least * ((f64::from(k) + 0.5) * step).exp());
        waves.map(|wave| of(wave) * wave * step).sum::<f64>() / PI
    };
    let strip = sum(60.0 / width, &|wave| {
        let half = wave * width / 2.0;
        let share = (half.sin() / half).powi(2);
        share / (sides.iter().map(|s| takes(wave, *s)).sum::<f64>() + TO_AIR)
    });
    let row = sum(PI / pitch, &|wave| {
        let along = (2.0 - 2.0 * (wave * pitch).cos()) / (pitch * pitch) * ALONG;
        let take = |&(depth, is_copper): &Side| {
            if is_copper {
                along * depth / 2.0 + THROUGH / depth
            } else {
                along * depth
            }
        };
        1.0 / (sides.iter().map(take).sum::<f64>() + TO_AIR)
    });
    (strip - row).max(0.0)
}

/// The same for a strip with copper of its own layer on both sides, across gaps.
fn strip_between(width: f64, gap: f64, sides: &[Side]) -> f64 {
    let pitch = width + 2.0 * gap;
    let share = |n: u32| {
        let half = PI * f64::from(n) / pitch * width;
        (half.sin() / half).powi(2)
    };
    let one = |n: u32| {
        let wave = 2.0 * PI * f64::from(n) / pitch;
        2.0 * share(n) / (pitch * sides.iter().map(|s| takes(wave, *s)).sum::<f64>())
    };
    (1..200).map(one).sum()
}

/// Parts of the squares of a layer that are copper.
struct Cover {
    /// Zones and pads.
    sheet: Vec<f64>,
    /// Tracks, by how much they lead across and down.
    tracks: [Vec<f64>; 2],
    /// Those that are wider than a square also conduct sideways.
    wide: [Vec<f64>; 2],
    /// Whose zone it is.
    net: Vec<usize>,
}

const NOBODY: usize = usize::MAX;

impl Cover {
    /// What a square conducts in a direction, where its laminate conducts so much.
    fn conducts(&self, i: usize, way: usize, thickness: f64, laminate: f64) -> f64 {
        let copper = COPPER * thickness;
        let along = laminate + copper * (self.sheet[i] + self.tracks[way][i]).min(1.0);
        let across = self.wide[1 - way][i].min(1.0);
        1.0 / ((1.0 - across) / along + across / (along + copper))
    }
}

/// The board as squares.
struct Squares {
    low: Point,
    pitch: f64,
    columns: usize,
    rows: usize,
    on_board: Vec<bool>,
    copper: Vec<Cover>,
    /// The longer side of the board.
    longest: f64,
    is_window: bool,
    /// The outline of the board has an inside.
    is_closed: bool,
}

/// Not a square: the point is not in the window.
const OUTSIDE: usize = usize::MAX;

impl Squares {
    fn scan(&self, finer: usize) -> Scan {
        Scan {
            origin: self.low,
            pitch: self.pitch / real(finer),
            columns: self.columns * finer,
            rows: self.rows * finer,
        }
    }

    /// The square a point is in. [`OUTSIDE`] a window; at its edge if it is past that of the board.
    fn at(&self, p: Point) -> usize {
        let place = |k: usize, most: usize| {
            let n = (p[k] - self.low[k]) / self.pitch;
            if self.is_window && !(0.0..real(most)).contains(&n) {
                return None;
            }
            Some(whole(n).min(most - 1))
        };
        match (place(0, self.columns), place(1, self.rows)) {
            (Some(x), Some(y)) => y * self.columns + x,
            _ => OUTSIDE,
        }
    }

    /// Smaller squares in a part of the board.
    fn window(&self, board: &BoardLayout, at: &[Vec<Point>]) -> Self {
        let ends = |k: usize| {
            let all = at.iter().flatten().map(|p| p[k]);
            let low = all.clone().fold(f64::INFINITY, f64::min);
            (low, all.fold(f64::NEG_INFINITY, f64::max))
        };
        let around = (4.0 * self.pitch).max(4.0);
        let (x, y) = (ends(0), ends(1));
        let size = [x.1 - x.0 + 2.0 * around, y.1 - y.0 + 2.0 * around];
        let area = size[0] * size[1] * real(board.layers.len());
        let pitch = (area / real(MOST_IN_WINDOW)).sqrt().max(0.15);
        Self::cut(board, [x.0 - around, y.0 - around], size, pitch, Some(self))
    }

    /// None if the board has no size.
    fn of(board: &BoardLayout, most_nodes: usize) -> Option<Self> {
        let all: Vec<Point> = if board.edges.is_empty() {
            let fills = board.fills.iter().flat_map(|f| f.outline.iter().copied());
            let tracks = board.tracks.iter().flat_map(|t| [t.from, t.to]);
            fills
                .chain(tracks)
                .chain(board.pads.iter().map(|p| p.at))
                .collect()
        } else {
            board.edges.iter().flatten().copied().collect()
        };
        let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for p in &all {
            for k in 0..2 {
                low[k] = low[k].min(p[k]);
                high[k] = high[k].max(p[k]);
            }
        }
        let size = [high[0] - low[0], high[1] - low[1]];
        if !(size[0] > 1.0 && size[1] > 1.0) || board.layers.is_empty() {
            return None;
        }
        let longest = size[0].max(size[1]);
        let few = (size[0] * size[1] * real(board.layers.len()) / real(most_nodes)).sqrt();
        let pitch = (longest / real(MOST)).max(few).max(0.25);
        Some(Self::cut(board, low, size, pitch, None))
    }

    fn cut(
        board: &BoardLayout,
        low: Point,
        size: Point,
        pitch: f64,
        whole_board: Option<&Self>,
    ) -> Self {
        let count = |k: usize| whole((size[k] / pitch).ceil()).max(1);
        let mut out = Self {
            low,
            pitch,
            columns: count(0),
            rows: count(1),
            on_board: Vec::new(),
            copper: Vec::new(),
            longest: whole_board.map_or(size[0].max(size[1]), |w| w.longest),
            is_window: whole_board.is_some(),
            is_closed: true,
        };
        let edges = board
            .edges
            .iter()
            .flat_map(|e| e.windows(2).map(|p| (p[0], p[1])));
        out.on_board = out.scan(1).inside(edges);
        // An outline that doesn't close leaves nothing inside. Take the whole box then.
        let filled = out.on_board.iter().filter(|b| **b).count();
        out.is_closed = match whole_board {
            Some(w) => w.is_closed,
            None => filled * 5 >= out.on_board.len(),
        };
        if !out.is_closed {
            out.on_board.fill(true);
        }
        out.copper = (0..board.layers.len())
            .map(|l| out.cover(board, l))
            .collect();
        out
    }

    fn cover(&self, board: &BoardLayout, layer: usize) -> Cover {
        const FINER: usize = 3;
        let fine = self.scan(FINER);
        let mut owner = vec![NOBODY; fine.columns * fine.rows];
        for fill in board.fills.iter().filter(|f| f.layer == layer) {
            let outline = &fill.outline;
            let next = |k: usize| outline[(k + 1) % outline.len()];
            let lines = (0..outline.len()).map(|k| (outline[k], next(k)));
            for (o, now) in owner.iter_mut().zip(fine.inside(lines)) {
                if now {
                    *o = fill.net;
                }
            }
        }
        let mut part = vec![0.0_f64; self.on_board.len()];
        let mut net = vec![NOBODY; self.on_board.len()];
        for (i, &o) in owner.iter().enumerate().filter(|(_, o)| **o != NOBODY) {
            let (x, y) = (i % fine.columns / FINER, i / fine.columns / FINER);
            part[y * self.columns + x] += 1.0 / real(FINER * FINER);
            net[y * self.columns + x] = o;
        }
        for pad in board.pads.iter().filter(|p| p.layers.contains(&layer)) {
            let spots = self.under(&pad.shape());
            let area: f64 = pad.shape().iter().map(|s| area_of(s)).sum();
            for &i in spots.iter().filter(|i| **i != OUTSIDE) {
                part[i] += area / (self.pitch * self.pitch) / real(spots.len());
            }
        }
        let empty = || [vec![0.0; part.len()], vec![0.0; part.len()]];
        let (mut tracks, mut wide) = (empty(), empty());
        for t in board.tracks.iter().filter(|t| t.layer == layer) {
            let length = distance(t.from, t.to).max(1e-9);
            let spots = self.along(t.from, t.to, t.width);
            let share = length * t.width / (self.pitch * self.pitch) / real(spots.len());
            for way in 0..2 {
                let leads = ((t.to[way] - t.from[way]) / length).powi(2);
                for &i in spots.iter().filter(|i| **i != OUTSIDE) {
                    tracks[way][i] += share * leads;
                    if t.width > self.pitch {
                        wide[way][i] += share * leads;
                    }
                }
            }
        }
        Cover {
            sheet: part,
            tracks,
            wide,
            net,
        }
    }

    /// Squares under a strip, each as often as it is long there.
    fn along(&self, from: Point, to: Point, width: f64) -> Vec<usize> {
        let length = distance(from, to);
        let steps = whole((length / self.pitch * 2.0).ceil()).max(1);
        let lanes = whole((width / self.pitch * 2.0).ceil()).max(1);
        let aside = if length > 1e-9 {
            [(from[1] - to[1]) / length, (to[0] - from[0]) / length]
        } else {
            [0.0, 0.0]
        };
        let mut out = Vec::with_capacity(steps * lanes);
        for k in 0..steps {
            let k = (real(k) + 0.5) / real(steps);
            for lane in 0..lanes {
                let off = ((real(lane) + 0.5) / real(lanes) - 0.5) * width;
                let p = |i: usize| from[i] + (to[i] - from[i]) * k + aside[i] * off;
                out.push(self.at([p(0), p(1)]));
            }
        }
        out
    }

    /// Squares under outlines, as often as they are covered.
    fn under(&self, shapes: &[Vec<Point>]) -> Vec<usize> {
        let mut out = Vec::new();
        for shape in shapes.iter().filter(|s| !s.is_empty()) {
            let end = |k: usize, f: fn(f64, f64) -> f64, start: f64| {
                shape.iter().map(|p| p[k]).fold(start, f)
            };
            let low = [0, 1].map(|k| end(k, f64::min, f64::INFINITY));
            let high = [0, 1].map(|k| end(k, f64::max, f64::NEG_INFINITY));
            let step = self.pitch / 4.0;
            let count = [0, 1].map(|k| whole(((high[k] - low[k]) / step).ceil()).clamp(1, 400));
            for y in 0..count[1] {
                for x in 0..count[0] {
                    let p = [(0, x), (1, y)].map(|(k, n)| {
                        low[k] + (high[k] - low[k]) * (real(n) + 0.5) / real(count[k])
                    });
                    if is_inside(shape, p) {
                        out.push(self.at(p));
                    }
                }
            }
            if out.is_empty() {
                out.push(self.at([(low[0] + high[0]) / 2.0, (low[1] + high[1]) / 2.0]));
            }
        }
        out
    }

    fn map(&self, warm: impl Fn(usize) -> f64) -> HeatMap {
        HeatMap {
            origin: self.low,
            pitch: self.pitch,
            columns: self.columns,
            rows: self.rows,
            warming_c: (0..self.on_board.len())
                .map(|i| if self.on_board[i] { warm(i) } else { f64::NAN })
                .collect(),
        }
    }
}

fn area_of(shape: &[Point]) -> f64 {
    let next = |k: usize| shape[(k + 1) % shape.len()];
    let twice: f64 = (0..shape.len())
        .map(|k| shape[k][0] * next(k)[1] - next(k)[0] * shape[k][1])
        .sum();
    (twice / 2.0).abs()
}

fn is_inside(shape: &[Point], p: Point) -> bool {
    let mut inside = false;
    for k in 0..shape.len() {
        let (a, b) = (shape[k], shape[(k + 1) % shape.len()]);
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < a[0] + (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1])
        {
            inside = !inside;
        }
    }
    inside
}

/// Copper that carries current: the squares it is in, its resistance when cool, and what it is warmer
/// than those squares for each of its watts.
struct Carrier {
    nodes: Vec<usize>,
    squares: f64,
    ohms: f64,
    over: f64,
}

/// None if the board has no size, or nothing on it gives off heat.
#[must_use]
pub fn warm(board: &BoardLayout, heat: &Heat, air: Air) -> Option<Warmth> {
    let gives = heat.parts.iter().any(|s| s.watts > 0.0)
        || heat.zones.iter().any(|z| z.2 > 0.0)
        || heat
            .tracks
            .iter()
            .chain(&heat.vias)
            .any(|t| t.1.abs() > 0.0);
    if !gives {
        return None;
    }
    let grid = Squares::of(board, MOST_NODES)?;
    let mut all = solve(board, heat, air, &grid, &[], None)?;
    if grid.pitch <= 0.4 {
        return Some(all);
    }
    // The pads of a small part are smaller than a square, so look again at those that count, with
    // the board around them as warm as it was found to be.
    let mut order: Vec<usize> = (0..heat.parts.len())
        .filter(|&k| heat.parts[k].watts > 0.0 && !heat.parts[k].at.is_empty())
        .collect();
    let about = |k: &usize| all.parts[*k] + 40.0 * heat.parts[*k].watts;
    order.sort_by(|a, b| about(b).total_cmp(&about(a)));
    for k in order.into_iter().take(CLOSER) {
        let window = grid.window(board, &heat.parts[k].at);
        let Some(near) = solve(board, heat, air, &window, &all.layers, None) else {
            continue;
        };
        all.parts[k] = near.parts[k];
        let around = 2.0 * grid.pitch;
        for (i, w) in all.map.warming_c.iter_mut().enumerate() {
            let corner = [i % grid.columns, i / grid.columns];
            let low = [0, 1].map(|k| grid.low[k] + real(corner[k]) * grid.pitch);
            let inner = [0, 1].map(|k| {
                let end = near.map.origin[k]
                    + near.map.pitch * real([near.map.columns, near.map.rows][k]);
                low[k] > near.map.origin[k] + around && low[k] + grid.pitch < end - around
            });
            if w.is_finite() && inner[0] && inner[1] {
                let high = low.map(|v| v + grid.pitch);
                *w = near.map.near(&[low, high]).unwrap_or(*w);
            }
        }
    }
    Some(all)
}

/// Follow the board in time from the moment `heat` is turned on.
/// What the air takes and what copper resists are those of the end, so it ends where [`warm`] does.
#[must_use]
pub fn over_time(board: &BoardLayout, heat: &Heat, air: Air) -> Option<Rise> {
    let grid = Squares::of(board, MOST_IN_TIME)?;
    let mut rise = Rise::default();
    solve(board, heat, air, &grid, &[], Some(&mut rise))?;
    Some(rise)
}

/// One set of squares. A window has its edge as warm as the layers of the whole board are there.
#[allow(clippy::too_many_lines)]
fn solve(
    board: &BoardLayout,
    heat: &Heat,
    air: Air,
    grid: &Squares,
    around: &[HeatMap],
    in_time: Option<&mut Rise>,
) -> Option<Warmth> {
    let (count, levels, pitch) = (grid.on_board.len(), board.layers.len(), grid.pitch);
    // The air is the first node, which the solver holds at 0.
    let mut node = vec![0; count];
    let mut on: Vec<usize> = Vec::new();
    for i in (0..count).filter(|&i| grid.on_board[i]) {
        node[i] = on.len() + 1;
        on.push(i);
    }
    if on.is_empty() {
        return None;
    }
    let id = |layer: usize, i: usize| match node.get(i) {
        None | Some(0) => 0,
        Some(n) => layer * on.len() + n,
    };
    let mut places = vec![[grid.low[0] - 1.0, grid.low[1] - 1.0]];
    for _ in 0..levels {
        places.extend(on.iter().map(|&i| {
            [
                grid.low[0] + (real(i % grid.columns) + 0.5) * pitch,
                grid.low[1] + (real(i / grid.columns) + 0.5) * pitch,
            ]
        }));
    }
    let gap = |l: usize| (board.layers[l + 1].depth_mm - board.layers[l].depth_mm).max(0.02);
    let depth = board.layers.last().map_or(1.6, |l| l.depth_mm).max(0.4);
    // Laminate goes to the nearer layer.
    let slab = |l: usize| {
        let above = if l > 0 { gap(l - 1) / 2.0 } else { 0.0 };
        let below = if l + 1 < levels { gap(l) / 2.0 } else { 0.0 };
        if levels == 1 {
            depth
        } else {
            above + below
        }
    };
    let mut links = Vec::new();
    for l in 0..levels {
        let conducts = |i: usize, way: usize| {
            let thickness = board.layers[l].thickness_mm;
            grid.copper[l].conducts(i, way, thickness, ALONG * slab(l))
        };
        for &i in &on {
            let right = (i % grid.columns + 1 < grid.columns).then_some(i + 1);
            let below = (i + grid.columns < count).then_some(i + grid.columns);
            for (way, j) in [(0, right), (1, below)] {
                let Some(j) = j.filter(|&j| grid.on_board[j]) else {
                    continue;
                };
                let (a, b) = (conducts(i, way), conducts(j, way));
                links.push((id(l, i), id(l, j), 2.0 * a * b / (a + b)));
            }
            if l + 1 < levels {
                links.push((id(l, i), id(l + 1, i), THROUGH * pitch * pitch / gap(l)));
            }
        }
    }
    let mut hole =
        |at: Point, drill: f64, layers: (usize, usize), net: Option<usize>, per_mm: f64| {
            let ring = (0..12).map(|k| (PI * f64::from(k) / 6.0).sin_cos());
            let radius = drill / 2.0 + PLATING_MM;
            let ring = ring.map(|(y, x)| [at[0] + radius * x, at[1] + radius * y]);
            let squares = grid.under(&[ring.collect()]);
            let share = 1.0 / real(squares.len());
            for &i in squares.iter().filter(|i| id(0, **i) > 0) {
                // It passes the zones of other nets through a hole in them.
                let is_apart = |l: usize| {
                    let c = &grid.copper[l];
                    c.sheet[i] > 0.5 && c.net[i] != NOBODY && net != Some(c.net[i])
                };
                let mut before: Option<usize> = None;
                let mut passed = Vec::new();
                for l in layers.0..=layers.1.min(levels - 1) {
                    if is_apart(l) {
                        passed.push(l);
                        continue;
                    }
                    let far = |a: usize, b: usize| {
                        (board.layers[a].depth_mm - board.layers[b].depth_mm)
                            .abs()
                            .max(0.02)
                    };
                    if let Some(b) = before {
                        links.push((id(b, i), id(l, i), share * per_mm / far(l, b)));
                    }
                    for f in passed.drain(..) {
                        let ring = ((radius + USUAL_GAP_MM) / radius).ln();
                        let gap = ring / (2.0 * PI * ALONG * slab(f));
                        links.push((id(l, i), id(f, i), share / (gap + far(l, f) / per_mm)));
                    }
                    before = Some(l);
                }
            }
        };
    let wall = |drill: f64| PI * (drill + PLATING_MM) * PLATING_MM;
    for v in &board.vias {
        hole(v.at, v.drill, v.layers, Some(v.net), COPPER * wall(v.drill));
    }
    for p in board
        .pads
        .iter()
        .filter(|p| p.hole > 0.0 && p.layers.len() > 1)
    {
        // The lead of a part and its solder.
        let filled = SOLDER * PI * p.hole * p.hole / 4.0;
        let per_mm = COPPER * wall(p.hole) + filled;
        hole(p.at, p.hole, (0, levels - 1), p.net, per_mm);
    }

    // Those on the board, and into how many equal shares they and those outside divide something.
    let nodes = |layer: usize, squares: Vec<usize>| {
        let outside = squares.iter().filter(|i| **i == OUTSIDE).count();
        let on: Vec<usize> = squares
            .into_iter()
            .map(|i| id(layer, i))
            .filter(|n| *n > 0)
            .collect();
        let shares = real(on.len() + outside);
        (on, shares)
    };
    let carriers = |list: &[(usize, f64)], make: &dyn Fn(usize) -> Option<Carrier>| {
        list.iter()
            .filter_map(|&(k, amps)| Some((k, amps, make(k)?)))
            .collect::<Vec<_>>()
    };
    let is_sheet = |l: usize, i: usize| grid.copper[l].sheet[i] > 0.5;
    let mut spreads: std::collections::HashMap<(u64, usize, usize, usize, bool), f64> =
        std::collections::HashMap::new();
    let mut over_square = |width: f64, l: usize, i: usize| {
        // The next sheet of copper above and below, or the far side of the board.
        let up = (0..l).rev().find(|&k| is_sheet(k, i));
        let down = (l + 1..levels).find(|&k| is_sheet(k, i));
        let inside = is_sheet(l, i);
        let key = (
            width.to_bits(),
            l,
            up.unwrap_or(99),
            down.unwrap_or(99),
            inside,
        );
        *spreads.entry(key).or_insert_with(|| {
            let z = |k: usize| board.layers[k].depth_mm;
            let mut sides = Vec::new();
            if l > 0 {
                sides.push((z(l) - up.map_or(0.0, z), up.is_some()));
            }
            if l + 1 < levels || levels == 1 {
                let far = down.map_or(depth, z);
                sides.push(((far - z(l)).max(0.02), down.is_some()));
            }
            if width >= pitch {
                0.0
            } else if inside {
                strip_between(width, USUAL_GAP_MM, &sides)
            } else {
                strip_over_square(width, pitch, &sides)
            }
        })
    };
    let mut track_over = Vec::new();
    for &(k, _) in &heat.tracks {
        let Some(t) = board.tracks.get(k) else {
            continue;
        };
        let spots = grid.along(t.from, t.to, t.width);
        // Wide copper is a sheet of its own.
        let inside: Vec<usize> = spots.into_iter().filter(|i| *i != OUTSIDE).collect();
        let Some(&i) = inside.get(inside.len() / 2) else {
            continue;
        };
        track_over.push((k, over_square(t.width, t.layer, i)));
    }
    let tracks = carriers(&heat.tracks, &|k| {
        let t = board.tracks.get(k)?;
        let length = distance(t.from, t.to);
        let (nodes, squares) = nodes(t.layer, grid.along(t.from, t.to, t.width));
        (length > 1e-6 && !nodes.is_empty()).then(|| Carrier {
            squares,
            nodes,
            ohms: track_ohms(board, t),
            over: track_over.iter().find(|o| o.0 == k).map_or(0.0, |o| o.1) / length,
        })
    });
    let vias = carriers(&heat.vias, &|k| {
        let v = board.vias.get(k)?;
        let i = grid.at(v.at);
        let last = v.layers.1.min(levels - 1);
        let nodes: Vec<usize> = (v.layers.0..=last)
            .map(|l| id(l, i))
            .filter(|n| *n > 0)
            .collect();
        let length = board.layers[last].depth_mm - board.layers[v.layers.0.min(last)].depth_mm;
        (!nodes.is_empty()).then(|| Carrier {
            squares: real(nodes.len()),
            nodes,
            ohms: RHO_MM * length / wall(v.drill),
            // It is warmest halfway between its ends.
            over: length / (8.0 * COPPER * wall(v.drill)),
        })
    });

    let mut steady = vec![0.0; places.len()];
    let mut seats = Vec::new();
    for s in &heat.parts {
        let layer = s.layer.min(levels - 1);
        let (under, shares) = nodes(layer, grid.under(&s.at));
        for &n in &under {
            steady[n] += s.watts.max(0.0) / shares;
        }
        let pads = s.at.iter();
        seats.push(
            pads.map(|p| nodes(layer, grid.under(std::slice::from_ref(p))).0)
                .collect::<Vec<_>>(),
        );
    }
    for &(layer, at, watts) in &heat.zones {
        let n = id(layer.min(levels - 1), grid.at(at));
        if n > 0 {
            steady[n] += watts;
        }
    }

    if grid.is_window {
        for &i in &on {
            let (x, y) = (i % grid.columns, i / grid.columns);
            if x == 0 || y == 0 || x + 1 == grid.columns || y + 1 == grid.rows {
                for (l, map) in around.iter().enumerate() {
                    let n = id(l, i);
                    links.push((0, n, HOLDS));
                    steady[n] += HOLDS * map.at(places[n]);
                }
            }
        }
    }

    let air_c = match air {
        Air::Still(c) => c,
        Air::Fixed(_) => REFERENCE_C,
    };
    let resists = |warming: f64| 1.0 + PER_KELVIN * (air_c + warming - REFERENCE_C);
    let mut warmth = vec![0.0_f64; places.len()];
    let (mut copper_watts, mut watts) = (0.0, 0.0);
    let own = |c: &Carrier, amps: f64, at: f64| {
        // As it warms itself, it resists more: over = own · watts(over).
        let cool = c.over * amps * amps * c.ohms;
        let over = cool * resists(at) / (1.0 - cool * PER_KELVIN).max(0.05);
        (at + over).min(MELTS_C)
    };
    let to_air = |warming: f64| {
        let side = match air {
            Air::Fixed(h) => h * 1e-6,
            Air::Still(c) => sheds(warming, c, grid.longest),
        };
        side * pitch * pitch
    };
    let mut taken: Vec<(usize, f64)> = Vec::new();
    let mut network = None;
    let mut given = Vec::new();
    for round in 0..ROUNDS {
        let mut inject = steady.clone();
        copper_watts = heat.zones.iter().map(|z| z.2).sum();
        for (_, amps, c) in tracks.iter().chain(&vias) {
            for &n in &c.nodes {
                let w = amps * amps * c.ohms * resists(own(c, *amps, warmth[n])) / c.squares;
                inject[n] += w;
                copper_watts += w;
            }
        }
        watts = inject.iter().sum();
        // What the air takes changes little after the first answer, so the board is only worked
        // through twice. After that, the change is heat that comes or goes at the surface.
        let sides = [0, levels - 1]
            .into_iter()
            .flat_map(|l| on.iter().map(move |&i| (l, i)));
        if round < 2 {
            taken.clear();
            for (l, i) in sides {
                taken.push((id(l, i), to_air(warmth[id(l, i)])));
            }
            let mut all = links.clone();
            all.extend(taken.iter().map(|&(n, w)| (0, n, w)));
            network = Some(Network::new(&places, &all));
        } else {
            for &(n, before) in &taken {
                inject[n] += (before - to_air(warmth[n])) * warmth[n];
            }
        }
        let next = network.as_ref()?.solve(&inject, 0);
        given = inject;
        let mut moved = 0.0_f64;
        for (w, n) in warmth.iter_mut().zip(next) {
            let n = n.unwrap_or(0.0).min(MELTS_C);
            moved = moved.max((n - *w).abs());
            *w = n;
        }
        let most = warmth.iter().copied().fold(0.0, f64::max);
        if round > 0 && moved < 0.02 + 0.001 * most {
            break;
        }
    }
    let at_most = |list: &[(usize, f64, Carrier)], warmth: &[f64]| -> Vec<(usize, f64)> {
        list.iter()
            .map(|(k, amps, c)| {
                let most = c.nodes.iter().map(|&n| own(c, *amps, warmth[n]));
                (*k, most.fold(0.0, f64::max))
            })
            .collect()
    };
    let under_parts = |warmth: &[f64]| -> Vec<f64> {
        let mean =
            |on: &Vec<usize>| on.iter().map(|&n| warmth[n]).sum::<f64>() / real(on.len().max(1));
        seats
            .iter()
            .map(|pads| pads.iter().map(mean).fold(0.0, f64::max))
            .collect()
    };
    if let Some(rise) = in_time {
        let mut all = links;
        all.extend(taken.iter().map(|&(n, w)| (0, n, w)));
        let mut stores = vec![0.0; places.len()];
        for l in 0..levels {
            for &i in &on {
                let c = &grid.copper[l];
                let tracks = c.tracks[0][i] + c.tracks[1][i];
                let copper = (c.sheet[i] + tracks).min(1.0) * board.layers[l].thickness_mm;
                stores[id(l, i)] = pitch * pitch * (copper * COPPER_STORES + slab(l) * FR4_STORES);
            }
        }
        for s in &heat.parts {
            let (under, shares) = nodes(s.layer.min(levels - 1), grid.under(&s.at));
            for n in under {
                stores[n] += s.stores / shares;
            }
        }
        let end = Network::new(&places, &all).solve(&given, 0);
        let end: Vec<f64> = end.into_iter().map(|w| w.unwrap_or(0.0)).collect();
        let course = |end_c: f64| Course {
            warming_c: Vec::new(),
            end_c,
        };
        rise.parts = under_parts(&end).into_iter().map(course).collect();
        let ends = at_most(&tracks, &end).into_iter();
        rise.tracks = ends.map(|(k, c)| (k, course(c))).collect();
        march(&places, &all, &stores, &given, &end, &mut |t, now| {
            rise.seconds.push(t);
            for (to, now) in rise.parts.iter_mut().zip(under_parts(now)) {
                to.warming_c.push(now);
            }
            for (to, now) in rise.tracks.iter_mut().zip(at_most(&tracks, now)) {
                to.1.warming_c.push(now.1);
            }
        });
    }
    Some(Warmth {
        map: grid.map(|i| warmth[id(0, i)].max(warmth[id(levels - 1, i)])),
        layers: (0..levels)
            .map(|l| grid.map(|i| warmth[id(l, i)]))
            .collect(),
        parts: under_parts(&warmth),
        tracks: at_most(&tracks, &warmth),
        vias: at_most(&vias, &warmth),
        copper_watts,
        watts,
    })
}

/// Go through time from cold until everything is within 1 % of `end`, in steps that grow, each of
/// second order and stable at any length (SDIRK2). `links` hold node 0, the air, at 0.
fn march(
    places: &[Point],
    links: &[(usize, usize, f64)],
    stores: &[f64],
    watts: &[f64],
    end: &[f64],
    tell: &mut dyn FnMut(f64, &[f64]),
) {
    let gamma = 1.0 - std::f64::consts::FRAC_1_SQRT_2;
    let most = end.iter().copied().fold(0.0, f64::max);
    let mut now = vec![0.0; places.len()];
    let (mut t, mut step) = (0.0, FIRST_STEP_S);
    // 2.5 to the 20th is far past any board.
    for _ in 0..20 {
        let keeps: Vec<f64> = stores.iter().map(|c| c / (gamma * step)).collect();
        let mut all = links.to_vec();
        all.extend((1..places.len()).map(|n| (0, n, keeps[n])));
        let network = Network::new(places, &all);
        let solve = |from: &[f64]| -> Vec<f64> {
            let inject: Vec<f64> = (0..from.len())
                .map(|n| {
                    if n == 0 {
                        0.0
                    } else {
                        keeps[n].mul_add(from[n], watts[n])
                    }
                })
                .collect();
            let next = network.solve(&inject, 0);
            next.into_iter().map(|w| w.unwrap_or(0.0)).collect()
        };
        for _ in 0..STEPS {
            let half = solve(&now);
            let from: Vec<f64> = now
                .iter()
                .zip(&half)
                .map(|(a, b)| a + (b - a) * (1.0 - gamma) / gamma)
                .collect();
            now = solve(&from);
            t += step;
            tell(t, &now);
        }
        if now.iter().zip(end).all(|(a, b)| b - a <= 0.01 * most) {
            break;
        }
        step *= LONGER;
    }
}
