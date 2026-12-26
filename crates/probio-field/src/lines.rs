//! Tracks as transmission lines: capacitance, inductance and loss per length of a cross-section.
//!
//! Charge on the copper and on the faces of the laminate is solved with boundary elements. Planes
//! are endless and taken care of by mirror images, so they need no elements. Inductance follows
//! from the capacitance of the same copper in air. Lengths are in millimetres.

use std::collections::HashMap;
use std::f64::consts::PI;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// Permittivity of empty space in pF/mm.
const EPS0: f64 = 8.854_187_8e-3;
/// Permeability of empty space in nH/mm.
const MU0: f64 = 0.4 * PI;
/// Speed of light in mm/ns.
pub const LIGHT_MM_NS: f64 = 299.792_458;
/// Places on a plane at which its charge is added up.
const PLANE_STEPS: u32 = 400;

/// Copper seen end-on. `net` 0 is ground, others are counted from 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    pub net: usize,
    pub left: f64,
    pub right: f64,
    pub bottom: f64,
    pub top: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Material {
    pub permittivity: f64,
    pub loss_tangent: f64,
}

pub const AIR: Material = Material {
    permittivity: 1.0,
    loss_tangent: 0.0,
};

/// Planes at `y` = 0 and at `ceiling`, laminate between them, and bars in it.
#[derive(Debug, Clone, PartialEq)]
pub struct CrossSection {
    pub has_floor: bool,
    /// Needs a floor.
    pub ceiling: Option<f64>,
    /// Laminate from `y` = 0 up, each with where it ends. Above the last is air.
    pub sheets: Vec<(f64, Material)>,
    /// Solder mask over the last sheet and over the bars that stand on it: its thickness.
    pub coat: Option<(f64, Material)>,
    pub bars: Vec<Bar>,
}

/// Per millimetre of length, by net without the ground.
#[derive(Debug, Clone, PartialEq)]
pub struct Lines {
    /// Capacitance matrix in pF/mm: positive on the diagonal, negative elsewhere.
    pub c: Vec<Vec<f64>>,
    /// Inductance matrix in nH/mm.
    pub l: Vec<Vec<f64>>,
}

#[derive(Debug, Clone, Copy)]
struct Element {
    middle: [f64; 2],
    half: f64,
    is_flat: bool,
    kind: Kind,
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    /// Copper of a net, and the permittivity in front of it.
    Copper(usize, f64),
    /// Between what is below or left, and what is above or right.
    Face(f64, f64),
}

/// ∫ ln(distance²)/2 along a piece on the x axis from `-h` to `h`, seen from (x, y).
fn log_integral(x: f64, y: f64, h: f64) -> f64 {
    let end = |u: f64| {
        let r2 = u * u + y * y;
        let a = if r2 > 0.0 { 0.5 * u * r2.ln() } else { 0.0 };
        let b = if y == 0.0 { 0.0 } else { y * (u / y).atan() };
        a - u + b
    };
    end(x + h) - end(x - h)
}

/// Its slope along x and along y.
fn log_slope(x: f64, y: f64, h: f64) -> [f64; 2] {
    let (p, m) = (x + h, x - h);
    let tiny = 1e-300;
    let along = 0.5 * ((p * p + y * y).max(tiny) / (m * m + y * y).max(tiny)).ln();
    let away = if y == 0.0 {
        0.0
    } else {
        (p / y).atan() - (m / y).atan()
    };
    [along, away]
}

/// A capacitance matrix, there once it is solved.
type Known = Arc<OnceLock<Option<Vec<Vec<f64>>>>>;
/// Matrices kept, of a few hundred bytes each.
const MOST_KNOWN: usize = 20_000;

impl CrossSection {
    fn material_at(&self, y: f64) -> f64 {
        if y < 0.0 {
            return 1.0;
        }
        self.sheets
            .iter()
            .find(|s| y < s.0)
            .map_or(1.0, |s| s.1.permittivity)
    }

    /// Permittivity just above or below something at `y`, in air if `is_air`.
    fn beside(&self, x: f64, y: f64) -> f64 {
        let end = self.sheets.last().map_or(0.0, |s| s.0);
        if y < end {
            return self.material_at(y);
        }
        match self.coat {
            Some((_, m)) if y < self.coat_top(x) => m.permittivity,
            _ => 1.0,
        }
    }

    /// Where the solder mask ends above a place.
    fn coat_top(&self, x: f64) -> f64 {
        let end = self.sheets.last().map_or(0.0, |s| s.0);
        let Some((thick, _)) = self.coat else {
            return end;
        };
        self.bars
            .iter()
            .filter(|b| b.top > end && x > b.left - thick && x < b.right + thick)
            .map(|b| b.top + thick)
            .fold(end + thick, f64::max)
    }

    /// The length that things are small or large against.
    fn scale(&self) -> f64 {
        let end = self.sheets.last().map_or(0.0, |s| s.0);
        let lowest = self.bars.iter().map(|b| b.bottom).fold(end, f64::min);
        let width = self
            .bars
            .iter()
            .filter(|b| b.net > 0)
            .map(|b| b.right - b.left)
            .fold(0.0, f64::max);
        if self.has_floor {
            lowest.max(width)
        } else {
            width.max(0.1)
        }
    }

    fn elements(&self, is_air: bool, fineness: f64) -> Vec<Element> {
        let mut out = Vec::new();
        let count = |v: f64| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let n = (v * fineness).round().max(2.0) as usize;
            n
        };
        // Short pieces at both ends, where charge gathers.
        let graded = |from: f64, to: f64, n: usize, each: &mut dyn FnMut(f64, f64)| {
            let place =
                |i: usize| from + (to - from) * 0.5 * (1.0 - (PI * i as f64 / n as f64).cos());
            for i in 0..n {
                let (a, b) = (place(i), place(i + 1));
                each((a + b) / 2.0, (b - a) / 2.0);
            }
        };
        for b in &self.bars {
            let thick = b.top - b.bottom;
            let near = |x: f64, y: f64| if is_air { 1.0 } else { self.beside(x, y) };
            // Ground beside a track only has to be there.
            let share = if b.net == 0 { 0.4 } else { 1.0 };
            let flat = count(24.0 * share);
            let sides = count((8.0 * (thick / (b.right - b.left)).sqrt()).clamp(4.0, 14.0) * share);
            let step = 1e-7 * (1.0 + thick);
            for (y, outside) in [(b.bottom, -step), (b.top, step)] {
                graded(b.left, b.right, flat, &mut |x, half| {
                    out.push(Element {
                        middle: [x, y],
                        half,
                        is_flat: true,
                        kind: Kind::Copper(b.net, near(x, y + outside)),
                    });
                });
            }
            for (x, outside) in [(b.left, -step), (b.right, step)] {
                graded(b.bottom, b.top, sides, &mut |y, half| {
                    out.push(Element {
                        middle: [x, y],
                        half,
                        is_flat: false,
                        kind: Kind::Copper(b.net, near(x + outside, y)),
                    });
                });
            }
        }
        if !is_air {
            self.faces(fineness, &mut out);
        }
        out
    }

    /// Where one material meets another, with short pieces near the copper.
    fn faces(&self, fineness: f64, out: &mut Vec<Element>) {
        let scale = self.scale();
        let low = self.bars.iter().map(|b| b.left).fold(f64::MAX, f64::min);
        let high = self.bars.iter().map(|b| b.right).fold(f64::MIN, f64::max);
        let reach = 12.0 * scale;
        let coat = self.coat.filter(|c| c.0 > 0.0);
        // Points at which the length of the pieces starts small again.
        let coarse = 0.5 * scale / fineness;
        let mut corners: Vec<[f64; 2]> = vec![[low - reach, coarse], [high + reach, coarse]];
        for b in &self.bars {
            let wide = b.right - b.left;
            let fine = if b.net == 0 { 0.01 } else { 0.0005 } * wide.min(scale) / fineness;
            corners.extend([[b.left, fine], [b.right, fine]]);
            if let Some((thick, _)) = coat {
                let fine = 0.4 * thick / fineness;
                corners.extend([[b.left - thick, fine], [b.right + thick, fine]]);
            }
        }
        corners.sort_by(|a, b| a[0].total_cmp(&b[0]));
        corners.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-9);
        let mut along = |y: &dyn Fn(f64) -> Option<(f64, f64, f64)>| {
            for w in corners.windows(2) {
                let middle = (w[0][0] + w[1][0]) / 2.0;
                let Some((y, below, above)) = y(middle) else {
                    continue;
                };
                if (below - above).abs() < 1e-9 {
                    continue;
                }
                // Longer and longer away from the two corners.
                let (mut a, mut b) = (w[0][0], w[1][0]);
                let mut push = |from: f64, to: f64| {
                    out.push(Element {
                        middle: [(from + to) / 2.0, y],
                        half: (to - from) / 2.0,
                        is_flat: true,
                        kind: Kind::Face(below, above),
                    });
                };
                let growth = 1.0 + 0.6 / fineness;
                let mut steps = [w[0][1], w[1][1]];
                loop {
                    let left = b - a;
                    if left <= 1.3 * (steps[0] + steps[1]) {
                        // What is left goes to the two in their proportion.
                        let cut = a + left * steps[0] / (steps[0] + steps[1]);
                        push(a, cut);
                        push(cut, b);
                        break;
                    }
                    // The finer end moves on first.
                    if steps[0] <= steps[1] {
                        push(a, a + steps[0]);
                        a += steps[0];
                        steps[0] *= growth;
                    } else {
                        push(b - steps[1], b);
                        b -= steps[1];
                        steps[1] *= growth;
                    }
                }
            }
        };
        let end = self.sheets.last().map_or(0.0, |s| s.0);
        if let (false, Some(first)) = (self.has_floor, self.sheets.first()) {
            along(&|x| {
                let is_copper = self
                    .bars
                    .iter()
                    .any(|b| x > b.left && x < b.right && b.bottom <= 1e-9);
                (!is_copper).then_some((0.0, 1.0, first.1.permittivity))
            });
        }
        for (i, s) in self.sheets.iter().enumerate() {
            if self.ceiling.is_some_and(|c| s.0 >= c - 1e-9) {
                continue;
            }
            let y = s.0;
            along(&|x| {
                let is_copper = self.bars.iter().any(|b| {
                    x > b.left && x < b.right && y >= b.bottom - 1e-9 && y <= b.top + 1e-9
                });
                let above = match (self.sheets.get(i + 1), coat) {
                    (Some(next), _) => next.1.permittivity,
                    (None, Some((_, m))) => m.permittivity,
                    (None, None) => 1.0,
                };
                (!is_copper).then_some((y, s.1.permittivity, above))
            });
        }
        let Some((thick, m)) = coat else { return };
        along(&|x| Some((self.coat_top(x), m.permittivity, 1.0)));
        // The upright faces of the mask beside the copper.
        for b in self.bars.iter().filter(|b| b.top > end) {
            for (x, side) in [(b.left - thick, -1.0), (b.right + thick, 1.0)] {
                let (inside, outside) = (
                    self.coat_top(x - side * 1e-6),
                    self.coat_top(x + side * 1e-6),
                );
                if inside - outside < 1e-9 {
                    continue;
                }
                let n = 2;
                let part = (inside - outside) / f64::from(n);
                for k in 0..n {
                    let (left, right) = if side > 0.0 {
                        (m.permittivity, 1.0)
                    } else {
                        (1.0, m.permittivity)
                    };
                    out.push(Element {
                        middle: [x, outside + (f64::from(k) + 0.5) * part],
                        half: part / 2.0,
                        is_flat: false,
                        kind: Kind::Face(left, right),
                    });
                }
            }
        }
    }

    /// Potential at a point for each unit of charge per area on an element, times ε₀.
    fn potential(&self, at: [f64; 2], e: &Element) -> f64 {
        let mut sum = 0.0;
        self.images(at, e, |x, y, half, sign| {
            sum -= sign * log_integral(x, y, half);
        });
        sum / (2.0 * PI) + self.rest(at, e).0
    }

    /// Field at a point, across or up, for each unit of charge per area on an element, times ε₀.
    fn field(&self, at: [f64; 2], e: &Element, is_up: bool) -> f64 {
        let mut sum = 0.0;
        self.images(at, e, |x, y, half, sign| {
            // In the axes of the element.
            let g = log_slope(x, y, half);
            sum += sign * if is_up == e.is_flat { g[1] } else { g[0] };
        });
        sum / (2.0 * PI) + self.rest(at, e).1[usize::from(is_up)]
    }

    /// The element and its mirror images near by, each as seen from its own axes.
    fn images(&self, at: [f64; 2], e: &Element, mut each: impl FnMut(f64, f64, f64, f64)) {
        let mut one = |y0: f64, sign: f64| {
            let (dx, dy) = (at[0] - e.middle[0], at[1] - y0);
            if e.is_flat {
                each(dx, dy, e.half, sign);
            } else {
                each(dy, dx, e.half, sign);
            }
        };
        let y0 = e.middle[1];
        match self.ceiling {
            _ if !self.has_floor => one(y0, 1.0),
            None => {
                one(y0, 1.0);
                one(-y0, -1.0);
            }
            Some(b) => {
                for k in [0.0, -1.0, 1.0] {
                    one(y0 + 2.0 * k * b, 1.0);
                    one(-y0 + 2.0 * k * b, -1.0);
                }
            }
        }
    }

    /// Between two planes, all images further away. They are smooth here, so a few points do.
    fn rest(&self, at: [f64; 2], e: &Element) -> (f64, [f64; 2]) {
        let (Some(b), true) = (self.ceiling, self.has_floor) else {
            return (0.0, [0.0; 2]);
        };
        let q = PI / b;
        let mut out = (0.0, [0.0; 2]);
        for (place, weight) in [
            (-0.774_596_669, 5.0 / 9.0),
            (0.0, 8.0 / 9.0),
            (0.774_596_669, 5.0 / 9.0),
        ] {
            let w = weight * e.half / (2.0 * PI);
            let (mut x0, mut y0) = (e.middle[0], e.middle[1]);
            if e.is_flat {
                x0 += place * e.half;
            } else {
                y0 += place * e.half;
            }
            let x = at[0] - x0;
            for (mirror, sign) in [(y0, 1.0), (-y0, -1.0)] {
                let y = at[1] - mirror;
                // ½ ln(2(cosh qx − cos qy)) and its slopes, less the three images taken by themselves.
                let below = (0.5 * q * x).sinh().powi(2) + (0.5 * q * y).sin().powi(2);
                let near: f64 = [0.0, -2.0 * b, 2.0 * b]
                    .iter()
                    .map(|s| x * x + (y - s).powi(2))
                    .product();
                // Right on one of them the two infinities cancel.
                let (value, slope) = if below < 1e-14 || near < 1e-14 * b.powi(6) {
                    ((q * q / 4.0 / (16.0 * b.powi(4))).ln() / 2.0, [0.0; 2])
                } else {
                    let mut slope = [
                        0.25 * q * (q * x).sinh() / below,
                        0.25 * q * (q * y).sin() / below,
                    ];
                    for s in [0.0, -2.0 * b, 2.0 * b] {
                        let r2 = x * x + (y - s).powi(2);
                        slope[0] -= x / r2;
                        slope[1] -= (y - s) / r2;
                    }
                    (0.5 * (below.ln() - near.ln()), slope)
                };
                out.0 -= sign * w * value;
                out.1[0] += sign * w * slope[0];
                out.1[1] += sign * w * slope[1];
            }
        }
        out
    }

    /// Charge per area of each element, times 1/ε₀, for one volt on each net in turn.
    fn charges(&self, elements: &[Element], nets: usize) -> Option<Vec<Vec<f64>>> {
        let n = elements.len();
        // Without a plane, only differences count, and all charge adds up to nothing.
        let size = n + usize::from(!self.has_floor);
        let mut m = vec![0.0; size * size];
        let mut right = vec![vec![0.0; size]; nets];
        for (i, e) in elements.iter().enumerate() {
            let row = &mut m[i * size..(i + 1) * size];
            match e.kind {
                Kind::Copper(net, _) => {
                    for (slot, other) in row.iter_mut().zip(elements) {
                        *slot = self.potential(e.middle, other);
                    }
                    if !self.has_floor {
                        row[n] = 1.0;
                    }
                    if net > 0 {
                        right[net - 1][i] = 1.0;
                    }
                }
                Kind::Face(below, above) => {
                    for (slot, other) in row.iter_mut().zip(elements) {
                        *slot = self.field(e.middle, other, e.is_flat);
                    }
                    // Its own field differs on its two sides.
                    row[i] -= (below + above) / (2.0 * (below - above));
                }
            }
        }
        if !self.has_floor {
            for (slot, e) in m[n * size..].iter_mut().zip(elements) {
                *slot = 2.0 * e.half;
            }
        }
        solve(&mut m, size, &mut right)?;
        Some(right)
    }

    /// Everything that the capacitance depends on. In air that is the copper alone.
    fn key(&self, is_air: bool, fineness: f64) -> Vec<u64> {
        let mut key = vec![
            u64::from(is_air) + 2 * u64::from(self.has_floor),
            fineness.to_bits(),
            self.ceiling.map_or(u64::MAX, f64::to_bits),
            self.bars.len() as u64,
        ];
        for b in &self.bars {
            key.push(b.net as u64);
            key.extend([b.left, b.right, b.bottom, b.top].map(f64::to_bits));
        }
        if !is_air {
            key.push(u64::from(self.coat.is_some()));
            for (to, m) in self.coat.iter().chain(&self.sheets) {
                key.extend([to.to_bits(), m.permittivity.to_bits()]);
            }
        }
        key
    }

    /// Tracks of one kind come back in every tool and on every net, so each is solved once.
    fn capacitance(&self, nets: usize, is_air: bool, fineness: f64) -> Option<Vec<Vec<f64>>> {
        static KNOWN: OnceLock<Mutex<HashMap<Vec<u64>, Known>>> = OnceLock::new();
        let known = {
            let mut all = KNOWN
                .get_or_init(Mutex::default)
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if all.len() >= MOST_KNOWN {
                all.clear();
            }
            Arc::clone(all.entry(self.key(is_air, fineness)).or_default())
        };
        // Whoever needs the same one meanwhile waits for it.
        known
            .get_or_init(|| self.new_capacitance(nets, is_air, fineness))
            .clone()
    }

    fn new_capacitance(&self, nets: usize, is_air: bool, fineness: f64) -> Option<Vec<Vec<f64>>> {
        let elements = self.elements(is_air, fineness);
        let charges = self.charges(&elements, nets)?;
        let mut c = vec![vec![0.0; nets]; nets];
        for (j, charge) in charges.iter().enumerate() {
            for (e, q) in elements.iter().zip(charge) {
                if let Kind::Copper(net, er) = e.kind {
                    if net > 0 {
                        c[net - 1][j] += EPS0 * er * q * 2.0 * e.half;
                    }
                }
            }
        }
        // Solved for each net on its own, so the two halves differ by the error left.
        for i in 0..nets {
            for j in 0..i {
                let mean = (c[i][j] + c[j][i]) / 2.0;
                c[i][j] = mean;
                c[j][i] = mean;
            }
        }
        Some(c)
    }

    fn is_sound(&self) -> bool {
        let is_bar = |b: &Bar| {
            [b.left, b.right, b.bottom, b.top]
                .iter()
                .all(|v| v.is_finite())
                && b.right > b.left
                && b.top > b.bottom
                && (!self.has_floor || b.bottom > 0.0)
                && self.ceiling.map_or(true, |c| b.top < c)
        };
        self.bars.iter().any(|b| b.net > 0)
            && self.bars.iter().all(is_bar)
            && (self.has_floor || self.bars.iter().any(|b| b.net == 0))
            && (self.has_floor || self.ceiling.is_none())
    }

    fn nets(&self) -> usize {
        self.bars.iter().map(|b| b.net).max().unwrap_or(0)
    }

    /// None if the copper makes no line: nothing to return in, or bars outside of the planes.
    #[must_use]
    pub fn solve(&self) -> Option<Lines> {
        self.solve_with(1.0)
    }

    /// With `fineness` times as many pieces.
    #[must_use]
    pub fn solve_with(&self, fineness: f64) -> Option<Lines> {
        if !self.is_sound() {
            return None;
        }
        let nets = self.nets();
        let c = self.capacitance(nets, false, fineness)?;
        let air = self.capacitance(nets, true, fineness)?;
        let mut l = vec![vec![0.0; nets]; nets];
        let mut m: Vec<f64> = air.concat();
        let mut unit = vec![vec![0.0; nets]; nets];
        for (i, u) in unit.iter_mut().enumerate() {
            u[i] = 1.0;
        }
        solve(&mut m, nets, &mut unit)?;
        for i in 0..nets {
            for j in 0..nets {
                l[i][j] = MU0 * EPS0 * unit[j][i];
            }
        }
        let is_good = c.iter().chain(&l).flatten().all(|v| v.is_finite())
            && (0..nets).all(|i| c[i][i] > 0.0 && l[i][i] > 0.0);
        is_good.then_some(Lines { c, l })
    }

    /// Permittivity and loss tangent of the laminate, by its height.
    pub(crate) fn mean_laminate(&self) -> (f64, f64) {
        let Some(last) = self.sheets.last().filter(|s| s.0 > 0.0) else {
            return (1.0, 0.0);
        };
        let mut from = 0.0;
        let mut sum = (0.0, 0.0);
        for (to, m) in &self.sheets {
            let share = (to - from) / last.0;
            sum.0 += share * m.permittivity;
            sum.1 += share * m.loss_tangent;
            from = *to;
        }
        sum
    }

    /// How much capacitance grows with the permittivity of all laminate, as if by its own size.
    pub(crate) fn growth(&self, lines: &Lines, fineness: f64) -> Option<Vec<Vec<f64>>> {
        const LITTLE: f64 = 0.05;
        let grown = |m: Material| Material {
            permittivity: m.permittivity * (1.0 + LITTLE),
            ..m
        };
        let more = Self {
            sheets: self.sheets.iter().map(|s| (s.0, grown(s.1))).collect(),
            coat: self.coat.map(|(t, m)| (t, grown(m))),
            ..self.clone()
        };
        let nets = self.nets();
        let more = more.capacitance(nets, false, fineness)?;
        Some(
            (0..nets)
                .map(|i| {
                    (0..nets)
                        .map(|j| (more[i][j] - lines.c[i][j]) / LITTLE)
                        .collect()
                })
                .collect(),
        )
    }

    /// ∮ of the product of two currents over all copper, planes included, for one ampere on each of
    /// the two lines, in 1/mm. Current at high frequencies runs where charge would sit in air.
    pub(crate) fn crowding(&self, fineness: f64) -> Option<Vec<Vec<f64>>> {
        let nets = self.nets();
        let elements = self.elements(true, fineness);
        let volts = self.charges(&elements, nets)?;
        // Charge for one ampere on each line, by way of the voltages it needs.
        let mut m: Vec<f64> = self.capacitance(nets, true, fineness)?.concat();
        let mut unit = vec![vec![0.0; nets]; nets];
        for (i, u) in unit.iter_mut().enumerate() {
            u[i] = EPS0;
        }
        solve(&mut m, nets, &mut unit)?;
        let charge: Vec<Vec<f64>> = unit
            .iter()
            .map(|u| {
                (0..elements.len())
                    .map(|k| volts.iter().zip(u).map(|(q, v)| q[k] * v).sum())
                    .collect()
            })
            .collect();
        let planes: Vec<Vec<Vec<f64>>> = self
            .has_floor
            .then_some(0.0)
            .into_iter()
            .chain(self.ceiling)
            .map(|y| {
                charge
                    .iter()
                    .map(|q| self.on_plane(y, &elements, q))
                    .collect()
            })
            .collect();
        let step = self.plane_step();
        Some(
            (0..nets)
                .map(|i| {
                    (0..nets)
                        .map(|j| {
                            let bars: f64 = elements
                                .iter()
                                .zip(charge[i].iter().zip(&charge[j]))
                                .map(|(e, (a, b))| a * b * 2.0 * e.half)
                                .sum();
                            let below: f64 = planes
                                .iter()
                                .flat_map(|p| p[i].iter().zip(&p[j]))
                                .map(|(a, b)| a * b * step)
                                .sum();
                            bars + below
                        })
                        .collect()
                })
                .collect(),
        )
    }

    /// From where on, and how far apart, the charge on a plane is looked at.
    fn plane_start(&self) -> (f64, f64) {
        let low = self.bars.iter().map(|b| b.left).fold(f64::MAX, f64::min);
        let high = self.bars.iter().map(|b| b.right).fold(f64::MIN, f64::max);
        let reach = 8.0 * self.scale();
        (
            low - reach,
            (high - low + 2.0 * reach) / f64::from(PLANE_STEPS),
        )
    }

    fn plane_step(&self) -> f64 {
        self.plane_start().1
    }

    /// Charge along a plane.
    fn on_plane(&self, y: f64, elements: &[Element], charge: &[f64]) -> Vec<f64> {
        let (from, step) = self.plane_start();
        (0..PLANE_STEPS)
            .map(|i| {
                let x = from + (f64::from(i) + 0.5) * step;
                elements
                    .iter()
                    .zip(charge)
                    .map(|(e, q)| q * self.field([x, y], e, true))
                    .sum()
            })
            .collect()
    }
}

impl Lines {
    /// Impedance in ohms and speed in mm/ns of a net with the others at ground.
    #[must_use]
    pub fn single(&self, i: usize) -> [f64; 2] {
        let (l, c) = (self.l[i][i], self.c[i][i]);
        [(1e3 * l / c).sqrt(), 1.0 / (l * c * 1e-3).sqrt()]
    }

    /// Between two nets that carry opposite signals: impedance and speed.
    #[must_use]
    pub fn differential(&self, a: usize, b: usize) -> [f64; 2] {
        let l = self.l[a][a] + self.l[b][b] - 2.0 * self.l[a][b];
        let c = (self.c[a][a] + self.c[b][b] - 2.0 * self.c[a][b]) / 4.0;
        [(1e3 * l / c).sqrt(), 1.0 / (l * c * 1e-3).sqrt()]
    }

    /// Of two nets that carry the same signal, against ground.
    #[must_use]
    pub fn common(&self, a: usize, b: usize) -> f64 {
        let l = (self.l[a][a] + self.l[b][b] + 2.0 * self.l[a][b]) / 4.0;
        let c = self.c[a][a] + self.c[b][b] + 2.0 * self.c[a][b];
        (1e3 * l / c).sqrt()
    }

    /// Share of the voltage on net `a` that shows up at the near end of net `b`, and what shows up
    /// at its far end for each mm run together and each V/ns of edge. Both ends are terminated.
    #[must_use]
    pub fn crosstalk(&self, a: usize, b: usize) -> [f64; 2] {
        let speed = self.single(b)[1];
        let inductive = self.l[a][b] / self.l[a][a].max(1e-12);
        let capacitive = -self.c[a][b] / self.c[b][b];
        [
            (inductive + capacitive) / 4.0,
            (capacitive - inductive) / (2.0 * speed),
        ]
    }
}

/// Pivots taken at a time. The rest of the matrix is gone through once for all of them.
const AT_ONCE: usize = 4;

/// Gaussian elimination with row exchange. Answers take the place of the right sides.
fn solve(m: &mut [f64], n: usize, right: &mut [Vec<f64>]) -> Option<()> {
    for first in (0..n).step_by(AT_ONCE) {
        let end = (first + AT_ONCE).min(n);
        // These few columns alone, keeping the factors where the zeros would come.
        for k in first..end {
            let best = (k..n).max_by(|&a, &b| m[a * n + k].abs().total_cmp(&m[b * n + k].abs()))?;
            if m[best * n + k].abs().total_cmp(&1e-14).is_lt() {
                return None;
            }
            if best != k {
                for j in first..n {
                    m.swap(k * n + j, best * n + j);
                }
                for r in right.iter_mut() {
                    r.swap(k, best);
                }
            }
            let (above, below) = m.split_at_mut((k + 1) * n);
            let pivot = &above[k * n + k..k * n + end];
            for row in below.chunks_exact_mut(n) {
                let by = row[k] / pivot[0];
                row[k] = by;
                for (x, p) in row[k + 1..end].iter_mut().zip(&pivot[1..]) {
                    *x -= by * p;
                }
            }
        }
        // What is right of them: first in their own rows, then in all rows below.
        for k in first + 1..end {
            let (above, own) = m.split_at_mut(k * n);
            for j in first..k {
                let by = own[j];
                for (x, p) in own[end..n].iter_mut().zip(&above[j * n + end..(j + 1) * n]) {
                    *x -= by * p;
                }
                for r in right.iter_mut() {
                    r[k] -= by * r[j];
                }
            }
        }
        let (above, below) = m.split_at_mut(end * n);
        for (i, row) in below.chunks_exact_mut(n).enumerate() {
            let (left, rest) = row.split_at_mut(end);
            let by = &left[first..];
            for r in right.iter_mut() {
                let known: f64 = by.iter().zip(&r[first..end]).map(|(a, b)| a * b).sum();
                r[end + i] -= known;
            }
            // Fewer than `AT_ONCE` are only left at the very end, with no rows below.
            let [a, b, c, d] = *by else { continue };
            let of = |k: usize| &above[(first + k) * n + end..(first + k + 1) * n];
            let pivots = of(0).iter().zip(of(1)).zip(of(2)).zip(of(3));
            for (x, (((p, q), r), s)) in rest.iter_mut().zip(pivots) {
                *x -= (a * p + b * q) + (c * r + d * s);
            }
        }
    }
    for r in right {
        for k in (0..n).rev() {
            let known: f64 = m[k * n + k + 1..(k + 1) * n]
                .iter()
                .zip(&r[k + 1..])
                .map(|(a, b)| a * b)
                .sum();
            r[k] = (r[k] - known) / m[k * n + k];
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sizes around whole groups of pivots, with the largest numbers off the diagonal.
    #[test]
    fn equations_of_any_size_are_solved() {
        for n in 1..=23_usize {
            let of = |i: usize, j: usize| {
                let swirl = ((i * 37 + j * 101 + i * j * 13) % 89) as f64 / 89.0 - 0.5;
                swirl + if (i + 1) % n == j { 4.0 } else { 0.0 }
            };
            let m: Vec<f64> = (0..n * n).map(|k| of(k / n, k % n)).collect();
            let known: Vec<Vec<f64>> = [1.0, -2.5]
                .iter()
                .map(|by| (0..n).map(|k| by * (k as f64 + 1.0)).collect())
                .collect();
            let mut right: Vec<Vec<f64>> = known
                .iter()
                .map(|x| {
                    (0..n)
                        .map(|i| (0..n).map(|j| of(i, j) * x[j]).sum())
                        .collect()
                })
                .collect();
            solve(&mut m.clone(), n, &mut right).unwrap();
            for (got, want) in right.iter().flatten().zip(known.iter().flatten()) {
                assert!(
                    (got - want).abs() < 1e-9 * want.abs().max(1.0),
                    "{n}: {got} {want}"
                );
            }
        }
        assert!(solve(&mut [1.0, 2.0, 2.0, 4.0], 2, &mut [vec![1.0, 1.0]]).is_none());
    }
}
