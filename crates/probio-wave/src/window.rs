//! The window: layers, bodies of metal, ports, and the equations of its fields.

use std::f64::consts::PI;

use probio_field::ports::Matrix;
use probio_field::waves::{Foil, Laminate};
use probio_field::{Complex64, Point};

use crate::front::{Elements, Factor, HELD};
use crate::mesh::Flat;

/// Permeability of empty space in nH/mm, and its permittivity in nF/mm.
const MU0: f64 = 0.4 * PI;
/// How far away planes are taken to be tied together by capacitors, vias or their size.
const TIED_MM: f64 = 30.0;
const EPS0: f64 = 8.854_187_8e-6;
/// Closer than this to the line of a port, a point of the mesh is on it.
const ON_PORT_MM: f64 = 0.01;

/// Metal inside an outline, less its holes, from one level to another. A sheet if they are the same.
#[derive(Debug, Clone, PartialEq)]
pub struct Body {
    pub outline: Vec<Point>,
    pub holes: Vec<Vec<Point>>,
    pub levels: (usize, usize),
}

/// Current into a track along a line across it, in equal parts from each of a few levels of planes:
/// `levels` are pairs of plane and track.
#[derive(Debug, Clone, PartialEq)]
pub struct Port {
    pub from: Point,
    pub to: Point,
    pub levels: Vec<(usize, usize)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    pub low: Point,
    pub high: Point,
    /// Depths of the levels in mm.
    pub levels: Vec<f64>,
    /// Which laminate is between each two levels. None is air.
    pub between: Vec<Option<usize>>,
    pub laminates: Vec<Laminate>,
    pub foil: Foil,
    pub bodies: Vec<Body>,
    pub ports: Vec<Port>,
    /// The sides, top and bottom let waves out. Else they are walls of metal.
    pub is_open: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cost {
    pub triangles: usize,
    pub unknowns: usize,
    /// Of the factor, in bytes.
    pub bytes: usize,
    /// Multiplications to factor.
    pub work: f64,
}

/// Matrices of a few prisms at a face of theirs, by row.
type Faces = Vec<(usize, Vec<f64>)>;

#[derive(Debug)]
pub struct Window {
    flat: Flat,
    levels: Vec<f64>,
    /// Unknowns of each prism: 3 edges below, 3 above, 3 upright.
    unknowns: Vec<[u32; 9]>,
    between: Vec<Option<usize>>,
    laminates: Vec<Laminate>,
    foil: Foil,
    size: usize,
    ports: Vec<Vec<(u32, f64)>>,
    /// Surfaces that let waves out, in siemens.
    open: Faces,
    /// What the board beyond the sides is to slow fields between its planes, in 1/nH.
    beyond: Faces,
    /// Surfaces of metal: the squared magnetic field along them for each volt·ns, in 1/nH².
    metal: Faces,
}

/// A matrix by row and column.
type Entry<'a> = &'a dyn Fn(usize, usize) -> f64;

/// Prisms, at one `s`.
struct At<'a> {
    of: &'a Window,
    s: f64,
    open: std::collections::HashMap<usize, &'a [f64]>,
    beyond: std::collections::HashMap<usize, &'a [f64]>,
}

fn is_inside(outline: &[Point], p: Point) -> bool {
    let mut inside = false;
    for (i, a) in outline.iter().enumerate() {
        let b = &outline[(i + 1) % outline.len()];
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
        {
            inside = !inside;
        }
    }
    inside
}

/// Inductive (1/nH) and capacitive (nF) parts of a prism, by row. Capacitance is that of vacuum.
fn prism(corners: [Point; 3], signs: [f64; 3], h: f64) -> ([[f64; 9]; 9], [[f64; 9]; 9]) {
    let [a, b, c] = corners;
    let twice = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]);
    let area = twice.abs() / 2.0;
    let slope = |p: Point, q: Point| [(p[1] - q[1]) / twice, (q[0] - p[0]) / twice];
    let g = [slope(b, c), slope(c, a), slope(a, b)];
    let dot = |u: [f64; 2], v: [f64; 2]| u[0] * v[0] + u[1] * v[1];
    let both = |i: usize, j: usize| area * if i == j { 1.0 / 6.0 } else { 1.0 / 12.0 };
    let ends = [(0, 1), (1, 2), (2, 0)];
    let turn = |k: usize| {
        signs[k] * 2.0 * (g[ends[k].0][0] * g[ends[k].1][1] - g[ends[k].0][1] * g[ends[k].1][0])
    };
    let mut flat = [[0.0; 3]; 3];
    let mut to_up = [[0.0; 3]; 3];
    for k in 0..3 {
        let (i, j) = ends[k];
        for m in 0..3 {
            let (p, q) = ends[m];
            flat[k][m] = signs[k]
                * signs[m]
                * (both(i, p) * dot(g[j], g[q])
                    - both(i, q) * dot(g[j], g[p])
                    - both(j, p) * dot(g[i], g[q])
                    + both(j, q) * dot(g[i], g[p]));
            to_up[k][m] = signs[k] * area / 3.0 * (dot(g[j], g[m]) - dot(g[i], g[m]));
        }
    }
    let (mut l, mut c) = ([[0.0; 9]; 9], [[0.0; 9]; 9]);
    for k in 0..3 {
        for m in 0..3 {
            for (x, y) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                let same = x == y;
                let mass = h * if same { 1.0 / 3.0 } else { 1.0 / 6.0 };
                let bend = if same { 1.0 / h } else { -1.0 / h };
                l[3 * x + k][3 * y + m] =
                    (turn(k) * turn(m) * area * mass + flat[k][m] * bend) / MU0;
                c[3 * x + k][3 * y + m] = EPS0 * flat[k][m] * mass;
            }
            l[6 + k][6 + m] = dot(g[k], g[m]) * area / h / MU0;
            c[6 + k][6 + m] = EPS0 * both(k, m) / h;
            for x in 0..2 {
                let v = -to_up[k][m] * if x == 0 { -1.0 } else { 1.0 } / h / MU0;
                l[3 * x + k][6 + m] = v;
                l[6 + m][3 * x + k] = v;
            }
        }
    }
    (l, c)
}

/// The turn of each of the nine shapes of a prism, at a place in its triangle and height (0 to 1).
fn turns(corners: [Point; 3], signs: [f64; 3], h: f64, at: [f64; 3], up: f64) -> [[f64; 3]; 9] {
    let [a, b, c] = corners;
    let twice = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]);
    let slope = |p: Point, q: Point| [(p[1] - q[1]) / twice, (q[0] - p[0]) / twice];
    let g = [slope(b, c), slope(c, a), slope(a, b)];
    let mut out = [[0.0; 3]; 9];
    for (k, (i, j)) in [(0, 1), (1, 2), (2, 0)].into_iter().enumerate() {
        let w = [0, 1].map(|x| signs[k] * (at[i] * g[j][x] - at[j] * g[i][x]));
        let turn = signs[k] * 2.0 * (g[i][0] * g[j][1] - g[i][1] * g[j][0]);
        for (x, share, step) in [(0, 1.0 - up, -1.0 / h), (1, up, 1.0 / h)] {
            out[3 * x + k] = [-w[1] * step, w[0] * step, turn * share];
        }
        out[6 + k] = [g[k][1] / h, -g[k][0] / h, 0.0];
    }
    out
}

/// Numbers of the edges on every level, and after them of the upright ones between.
struct Numbers {
    points: usize,
    edges: usize,
    levels: usize,
}

impl Numbers {
    const fn along(&self, level: usize, edge: usize) -> usize {
        level * self.edges + edge
    }
    const fn upright(&self, level: usize, point: usize) -> usize {
        self.edges * self.levels + level * self.points + point
    }
    const fn all(&self) -> usize {
        self.upright(self.levels - 1, 0)
    }
}

impl Window {
    /// None if the outlines are broken, or a port is not between two pieces of metal.
    pub fn new(shape: &Shape, size: &dyn Fn(Point) -> f64) -> Option<Self> {
        let across = shape.ports.iter().map(|p| vec![p.from, p.to]);
        let outlines: Vec<Vec<Point>> = shape
            .bodies
            .iter()
            .flat_map(|b| std::iter::once(&b.outline).chain(&b.holes))
            .map(|o| crate::mesh::clip(o, shape.low, shape.high))
            .filter(|o| o.len() > 2)
            .chain(across)
            .collect();
        let flat = Flat::new(shape.low, shape.high, &outlines, size)?;
        let nt = flat.triangles.len();
        let ids = Numbers {
            points: flat.points.len(),
            edges: flat.edges.len(),
            levels: shape.levels.len(),
        };
        let gaps = ids.levels - 1;
        let mut held = vec![false; ids.all()];
        let mut solid = vec![false; nt * gaps];
        for body in &shape.bodies {
            for t in 0..nt {
                let p = flat.middle(t);
                if !is_inside(&body.outline, p) || body.holes.iter().any(|h| is_inside(h, p)) {
                    continue;
                }
                for l in body.levels.0..=body.levels.1 {
                    flat.sides[t]
                        .iter()
                        .for_each(|&e| held[ids.along(l, e)] = true);
                    if l < body.levels.1 {
                        solid[l * nt + t] = true;
                        let corners = flat.triangles[t].iter();
                        corners.for_each(|&v| held[ids.upright(l, v)] = true);
                    }
                }
            }
        }
        // At the walls, an edge is the side of only one triangle.
        let mut sides = vec![0; ids.edges];
        flat.sides.iter().flatten().for_each(|e| sides[*e] += 1);
        if !shape.is_open {
            for e in (0..ids.edges).filter(|e| sides[*e] == 1) {
                (0..ids.levels).for_each(|l| held[ids.along(l, e)] = true);
                for (l, v) in (0..gaps).flat_map(|l| flat.edges[e].map(|v| (l, v))) {
                    held[ids.upright(l, v)] = true;
                }
            }
            for l in [0, gaps] {
                held[ids.along(l, 0)..ids.along(l + 1, 0)].fill(true);
            }
        }
        // Only what some prism outside of metal uses.
        let mut count = 0;
        let mut number = vec![HELD; ids.all()];
        let mut unknowns = Vec::with_capacity(nt * gaps);
        for l in 0..gaps {
            for t in 0..nt {
                let mut out = [HELD; 9];
                for k in (0..3).filter(|_| !solid[l * nt + t]) {
                    let (e, v) = (flat.sides[t][k], flat.triangles[t][k]);
                    for (at, id) in [
                        (k, ids.along(l, e)),
                        (3 + k, ids.along(l + 1, e)),
                        (6 + k, ids.upright(l, v)),
                    ] {
                        if held[id] {
                            continue;
                        }
                        if number[id] == HELD {
                            number[id] = count;
                            count += 1;
                        }
                        out[at] = number[id];
                    }
                }
                unknowns.push(out);
            }
        }
        // Points that touch metal, by level.
        let mut touching = vec![false; ids.points * ids.levels];
        for (l, e) in (0..ids.levels).flat_map(|l| (0..ids.edges).map(move |e| (l, e))) {
            if held[ids.along(l, e)] {
                flat.edges[e]
                    .iter()
                    .for_each(|v| touching[l * ids.points + v] = true);
            }
        }
        let ports = shape.ports.iter().map(|p| {
            let long = [p.to[0] - p.from[0], p.to[1] - p.from[1]];
            let square = long[0] * long[0] + long[1] * long[1];
            let mut on: Vec<(f64, usize)> = (0..ids.points)
                .filter(|v| {
                    let mut ends = p.levels.iter().flat_map(|l| [l.0, l.1]);
                    ends.all(|l| touching[l * ids.points + v])
                })
                .filter_map(|v| {
                    let d = [0, 1].map(|k| flat.points[v][k] - p.from[k]);
                    let t = (d[0] * long[0] + d[1] * long[1]) / square;
                    let off = (d[0] * long[1] - d[1] * long[0]).abs() / square.sqrt();
                    let near = 0.011 / square.sqrt();
                    (off < ON_PORT_MM && (-near..=1.0 + near).contains(&t)).then_some((t, v))
                })
                .collect();
            on.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut out = Vec::new();
            for (i, &(t, v)) in on.iter().enumerate() {
                let before = if i > 0 { on[i - 1].0 } else { t };
                let after = on.get(i + 1).map_or(t, |a| a.0);
                for &(plane, track) in &p.levels {
                    let share = if plane < track { 0.5 } else { -0.5 } * (after - before);
                    for l in plane.min(track)..plane.max(track) {
                        out.push((number[ids.upright(l, v)], share));
                    }
                }
            }
            #[allow(clippy::cast_precision_loss)]
            let whole = (on.last()?.0 - on.first()?.0) * p.levels.len() as f64;
            for o in &mut out {
                o.1 /= whole;
            }
            let is_free = out.iter().all(|o| o.0 != HELD);
            (is_free && on.len() > 1).then_some(out)
        });
        let ports = ports.collect::<Option<Vec<_>>>()?;
        let mut out = Self {
            flat,
            levels: shape.levels.clone(),
            unknowns,
            between: shape.between.clone(),
            laminates: shape.laminates.clone(),
            foil: shape.foil,
            size: count as usize,
            ports,
            open: Vec::new(),
            beyond: Vec::new(),
            metal: Vec::new(),
        };
        let is_wall: Vec<bool> = sides.iter().map(|s| *s == 1).collect();
        if shape.is_open {
            (out.open, out.beyond) = out.openings(&is_wall);
        }
        out.metal = out.faces_of_metal(&is_wall, &solid);
        Some(out)
    }

    fn corners(&self, prism: usize) -> ([Point; 3], [f64; 3], f64, usize) {
        let nt = self.flat.triangles.len();
        let (l, t) = (prism / nt, prism % nt);
        let c = self.flat.triangles[t];
        let signs = [(0, 1), (1, 2), (2, 0)]
            .map(|(a, b): (usize, usize)| if c[a] < c[b] { 1.0 } else { -1.0 });
        (
            c.map(|v| self.flat.points[v]),
            signs,
            self.levels[l + 1] - self.levels[l],
            l,
        )
    }

    fn laminate(&self, prism: usize) -> Option<usize> {
        self.between[prism / self.flat.triangles.len()]
    }

    /// Outer faces with the wave impedance of what is behind them.
    ///
    /// A wave that leaves between two planes spreads out in a circle. When it is long against the window,
    /// what it meets is not that impedance but the inductance of the planes up to where parts or their
    /// edges tie them together.
    fn openings(&self, is_wall: &[bool]) -> (Faces, Faces) {
        let away = [0, 1].map(|k| {
            let of = |p: &Point| p[k];
            let high = self.flat.points.iter().map(of).fold(f64::MIN, f64::max);
            high - self.flat.points.iter().map(of).fold(f64::MAX, f64::min)
        });
        let around = (away[0] + away[1]) / 4.0;
        let per_henry = 1.0 / (MU0 * around * (TIED_MM / around).max(2.0).ln());
        let mut beyond = Vec::new();
        let nt = self.flat.triangles.len();
        let last = self.levels.len() - 2;
        let mut out = Vec::new();
        for at in 0..self.unknowns.len() {
            let (corners, signs, h, l) = self.corners(at);
            let er = self
                .laminate(at)
                .map_or(1.0, |k| self.laminates[k].permittivity);
            let siemens = (EPS0 * er / MU0).sqrt();
            let mut m = vec![0.0; 81];
            let mut has = false;
            // The mass of a triangle is that of a prism over a third of its height.
            let (_, c) = prism(corners, signs, 1.0);
            for x in [(l == 0).then_some(0), (l == last).then_some(1)]
                .into_iter()
                .flatten()
            {
                has = true;
                for (k, j) in (0..3).flat_map(|k| (0..3).map(move |j| (k, j))) {
                    m[(3 * x + k) * 9 + 3 * x + j] += siemens * c[k][j] * 3.0 / EPS0;
                }
            }
            let mut side = vec![0.0; 81];
            let mut is_side = false;
            for k in (0..3).filter(|k| is_wall[self.flat.sides[at % nt][*k]]) {
                is_side = true;
                let (a, b) = (k, (k + 1) % 3);
                let w = (corners[a][0] - corners[b][0]).hypot(corners[a][1] - corners[b][1]);
                for (x, y) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                    let part = if x == y { 1.0 / 3.0 } else { 1.0 / 6.0 };
                    side[(3 * x + k) * 9 + 3 * y + k] += h * part / w;
                    let (p, q) = ([a, b][x], [a, b][y]);
                    side[(6 + p) * 9 + 6 + q] += w * part / h;
                }
            }
            if is_side {
                has = true;
                m.iter_mut().zip(&side).for_each(|(m, v)| *m += siemens * v);
                if self.laminate(at).is_some() {
                    for v in &mut side {
                        *v *= per_henry;
                    }
                    beyond.push((at, side));
                }
            }
            if has {
                out.push((at, m));
            }
        }
        (out, beyond)
    }

    /// Faces of prisms that lie on metal, with the square of the magnetic field along them.
    fn faces_of_metal(&self, is_wall: &[bool], solid: &[bool]) -> Faces {
        let nt = self.flat.triangles.len();
        let gauss = [0.5 - 0.5 / 3.0_f64.sqrt(), 0.5 + 0.5 / 3.0_f64.sqrt()];
        let mut out = Vec::new();
        for at in (0..self.unknowns.len()).filter(|at| !solid[*at]) {
            let ids = &self.unknowns[at];
            let (corners, signs, h, l) = self.corners(at);
            let mut m = vec![0.0; 81];
            let mut has = false;
            // Places on a face, each with its area and the two directions along the face.
            let mut take = |place: [f64; 3], up: f64, area: f64, along: [[f64; 3]; 2]| {
                has = true;
                let turns = turns(corners, signs, h, place, up);
                for way in along {
                    let part = turns.map(|t| t[0] * way[0] + t[1] * way[1] + t[2] * way[2]);
                    for (i, j) in (0..9).flat_map(|i| (0..9).map(move |j| (i, j))) {
                        m[i * 9 + j] += area * part[i] * part[j] / (MU0 * MU0);
                    }
                }
            };
            let [a, b, c] = corners;
            let area = ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs() / 2.0;
            for x in 0..2 {
                let is_outside = (l == 0 && x == 0) || (l + 2 == self.levels.len() && x == 1);
                if !is_outside && (0..3).all(|k| ids[3 * x + k] == HELD) {
                    for k in 0..3 {
                        // The middles of the sides.
                        let mut place = [0.5; 3];
                        place[k] = 0.0;
                        let along = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
                        take(place, [0.0, 1.0][x], area / 3.0, along);
                    }
                }
            }
            for k in (0..3).filter(|k| !is_wall[self.flat.sides[at % nt][*k]]) {
                let (p, q) = (k, (k + 1) % 3);
                let all = [ids[k], ids[3 + k], ids[6 + p], ids[6 + q]];
                if all.iter().any(|u| *u != HELD) {
                    continue;
                }
                let d = [corners[q][0] - corners[p][0], corners[q][1] - corners[p][1]];
                let w = d[0].hypot(d[1]);
                for (t, up) in gauss.iter().flat_map(|t| gauss.map(|u| (*t, u))) {
                    let mut place = [0.0; 3];
                    place[p] = 1.0 - t;
                    place[q] = t;
                    let along = [[d[0] / w, d[1] / w, 0.0], [0.0, 0.0, 1.0]];
                    take(place, up, w * h / 4.0, along);
                }
            }
            if has {
                out.push((at, m));
            }
        }
        out
    }

    fn at(&self, s: f64) -> At<'_> {
        At {
            of: self,
            s,
            open: self.open.iter().map(|o| (o.0, &o.1[..])).collect(),
            beyond: self.beyond.iter().map(|o| (o.0, &o.1[..])).collect(),
        }
    }

    #[must_use]
    pub const fn unknowns(&self) -> usize {
        self.size
    }

    #[must_use]
    pub fn triangles(&self) -> usize {
        self.flat.triangles.len()
    }

    /// What it takes to solve, without doing so.
    #[must_use]
    pub fn cost(&self) -> Cost {
        let (kept, work) = Factor::plan(&self.at(1.0), self.size).cost();
        Cost {
            triangles: self.flat.triangles.len(),
            unknowns: self.size,
            bytes: kept * std::mem::size_of::<f32>(),
            work,
        }
    }

    /// `(G + C)·q + C·p` with the permittivity of each laminate, as the equations at one `s` have them.
    fn sway(&self, er: &[f64], q: &[f64], p: &[f64]) -> Vec<f64> {
        let mut out = vec![0.0; self.size];
        let at = |u: u32, x: &[f64]| if u == HELD { 0.0 } else { x[u as usize] };
        for (e, ids) in self.unknowns.iter().enumerate() {
            if ids.iter().all(|u| *u == HELD) {
                continue;
            }
            let (corners, signs, h, _) = self.corners(e);
            let c = prism(corners, signs, h).1;
            let er = self.laminate(e).map_or(1.0, |k| er[k]);
            let from = ids.map(|u| at(u, p) * er);
            for (row, &u) in c.iter().zip(ids).filter(|r| *r.1 != HELD) {
                out[u as usize] += dot(row, &from);
            }
        }
        for (e, m) in &self.open {
            let ids = &self.unknowns[*e];
            let from = ids.map(|u| at(u, q));
            for (row, &u) in m.chunks_exact(9).zip(ids).filter(|r| *r.1 != HELD) {
                out[u as usize] += dot(row, &from);
            }
        }
        out
    }

    /// The parts of the equations between a few solutions: inductive, open, metal, and the capacitance of
    /// air and of each laminate as if it were air.
    fn project(&self, basis: &[Vec<f64>]) -> Vec<Vec<f64>> {
        let n = basis.len();
        let mut parts = vec![vec![0.0; n * n]; 4 + self.laminates.len()];
        // Values of all solutions at one element, by unknown.
        let mut here = vec![0.0; 9 * n];
        let mut add = |ids: &[u32; 9], ms: &[(usize, Entry)]| {
            for (i, &u) in ids.iter().enumerate() {
                for (v, b) in here[i * n..].iter_mut().zip(basis) {
                    *v = if u == HELD { 0.0 } else { b[u as usize] };
                }
            }
            let mut turned = vec![0.0; n];
            for (part, m) in ms {
                for i in (0..9).filter(|i| ids[*i] != HELD) {
                    turned.fill(0.0);
                    for j in (0..9).filter(|j| ids[*j] != HELD) {
                        let by = m(i, j);
                        let from = &here[j * n..(j + 1) * n];
                        turned.iter_mut().zip(from).for_each(|(t, f)| *t += by * f);
                    }
                    for (a, row) in parts[*part].chunks_exact_mut(n).enumerate() {
                        let by = here[i * n + a];
                        row.iter_mut().zip(&turned).for_each(|(r, t)| *r += by * t);
                    }
                }
            }
        };
        for (e, ids) in self.unknowns.iter().enumerate() {
            if ids.iter().all(|u| *u == HELD) {
                continue;
            }
            let (corners, signs, h, _) = self.corners(e);
            let (l, c) = prism(corners, signs, h);
            let part = self.laminate(e).map_or(3, |k| 4 + k);
            add(ids, &[(0, &|i, j| l[i][j]), (part, &|i, j| c[i][j])]);
        }
        for (part, faces) in [(0, &self.beyond), (1, &self.open), (2, &self.metal)] {
            for (e, m) in faces {
                add(&self.unknowns[*e], &[(part, &|i, j| m[i * 9 + j])]);
            }
        }
        parts
    }

    /// Factor at `s` (rad/ns) and take so many solutions for each port.
    ///
    /// Times `s` the equations are of second order in it. Their derivatives at the point of the
    /// factorisation follow from each other, with one solution for each (SOAR, Bai and Su 2005).
    #[must_use]
    pub fn reduce(&self, s: f64, rounds: usize) -> Option<Reduced> {
        let factor = Factor::new(&self.at(s), self.size)?;
        let er = self
            .permittivity(Complex64::new(s, 0.0))
            .map(|e| e.re)
            .collect::<Vec<f64>>();
        let mut basis: Vec<Vec<f64>> = Vec::new();
        for port in &self.ports {
            let mut x = vec![0.0; self.size];
            for &(u, v) in port {
                x[u as usize] = v;
            }
            factor.solve(&mut x);
            let size = dot(&x, &x).sqrt();
            for v in &mut x {
                *v /= size;
            }
            let mut own = vec![x];
            let mut beside = vec![vec![0.0; self.size]];
            while own.len() < rounds {
                let (q, p) = (own.last()?, beside.last()?);
                let mut inject: Vec<f64> = q.iter().zip(p).map(|(q, p)| 2.0 * s * q + p).collect();
                inject = self.sway(&er, q, &inject);
                // The factor is of the equations over `s`.
                for v in &mut inject {
                    *v *= -1.0 / s;
                }
                factor.solve(&mut inject);
                let was = dot(&inject, &inject).sqrt();
                let mut next = q.clone();
                for _ in 0..2 {
                    for (q, p) in own.iter().zip(&beside) {
                        let along = dot(q, &inject);
                        add(&mut inject, -along, q);
                        add(&mut next, -along, p);
                    }
                }
                let size = dot(&inject, &inject).sqrt();
                if size < 1e-10 * was {
                    break;
                }
                inject.iter_mut().chain(&mut next).for_each(|v| *v /= size);
                own.push(inject);
                beside.push(next);
            }
            for mut x in own {
                for _ in 0..2 {
                    for b in &basis {
                        let along = dot(b, &x);
                        add(&mut x, -along, b);
                    }
                }
                let size = dot(&x, &x).sqrt();
                if size > 1e-8 {
                    for v in &mut x {
                        *v /= size;
                    }
                    basis.push(x);
                }
            }
        }
        Some(Reduced {
            parts: self.project(&basis),
            laminates: self.laminates.clone(),
            foil: self.foil,
            ports: self
                .ports
                .iter()
                .map(|p| {
                    let volts = |b: &Vec<f64>| p.iter().map(|&(u, v)| v * b[u as usize]).sum();
                    basis.iter().map(volts).collect()
                })
                .collect(),
        })
    }

    fn permittivity(&self, s: Complex64) -> impl Iterator<Item = Complex64> + '_ {
        self.laminates.iter().map(move |l| l.at(s))
    }
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    // In four sums, which a compiler may keep side by side.
    let mut sums = [0.0; 4];
    let (x, y) = (a.chunks_exact(4), b.chunks_exact(4));
    let rest: f64 = x
        .remainder()
        .iter()
        .zip(y.remainder())
        .map(|(a, b)| a * b)
        .sum();
    for (a, b) in x.zip(y) {
        (0..4).for_each(|k| sums[k] += a[k] * b[k]);
    }
    rest + sums.iter().sum::<f64>()
}

fn add(to: &mut [f64], by: f64, x: &[f64]) {
    to.iter_mut().zip(x).for_each(|(t, x)| *t += by * x);
}

impl Elements for At<'_> {
    fn count(&self) -> usize {
        self.of.unknowns.len()
    }

    fn middle(&self, element: usize) -> [f64; 3] {
        let nt = self.of.flat.triangles.len();
        let (l, t) = (element / nt, element % nt);
        let [x, y] = self.of.flat.middle(t);
        [x, y, (self.of.levels[l] + self.of.levels[l + 1]) / 2.0]
    }

    fn unknowns(&self, element: usize) -> &[u32] {
        &self.of.unknowns[element]
    }

    fn matrix(&self, element: usize, out: &mut Vec<f64>) {
        let (corners, signs, h, _) = self.of.corners(element);
        let (l, c) = prism(corners, signs, h);
        let s = Complex64::new(self.s, 0.0);
        let er = self
            .of
            .laminate(element)
            .map_or(1.0, |k| self.of.laminates[k].at(s).re);
        out.clear();
        for i in 0..9 {
            out.extend((0..9).map(|j| l[i][j] / self.s + self.s * er * c[i][j]));
        }
        if let Some(g) = self.open.get(&element) {
            out.iter_mut().zip(*g).for_each(|(o, g)| *o += g);
        }
        if let Some(l) = self.beyond.get(&element) {
            out.iter_mut().zip(*l).for_each(|(o, l)| *o += l / self.s);
        }
    }
}

/// The window as its ports see it.
#[derive(Debug, Clone, PartialEq)]
pub struct Reduced {
    /// Inductive, open, metal, air and each laminate, by row.
    parts: Vec<Vec<f64>>,
    laminates: Vec<Laminate>,
    foil: Foil,
    /// Voltage of each solution at each port.
    ports: Vec<Vec<f64>>,
}

impl Reduced {
    /// How many solutions it is made of.
    #[must_use]
    pub fn size(&self) -> usize {
        self.ports.first().map_or(0, Vec::len)
    }

    /// Impedance between the ports at `s` in 1/ns.
    #[must_use]
    pub fn impedance(&self, s: Complex64) -> Option<Matrix> {
        let (n, m) = (self.size(), self.ports.len());
        // The field goes a skin depth into metal, which takes as much voltage as that much more room.
        let face = self.foil.face_ohm(s);
        let mut weights = vec![s.inv(), 1.0.into(), -face / (s * s), s];
        weights.extend(self.laminates.iter().map(|l| s * l.at(s)));
        let y = Matrix::of(n, |i, j| {
            let of = weights.iter().zip(&self.parts);
            of.map(|(w, p)| w * p[i * n + j]).sum()
        });
        let b = Matrix::of(n, |i, j| self.ports.get(j).map_or(0.0, |p| p[i]).into());
        let x = y.solve(&b)?;
        Some(Matrix::of(m, |i, j| {
            (0..n).map(|k| x[(k, j)] * self.ports[i][k]).sum()
        }))
    }
}
