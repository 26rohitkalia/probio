//! Triangles over the window that follow every outline, fine where asked and coarse elsewhere.

use std::collections::{BTreeSet, HashMap};

use probio_field::Point;
use spade::{
    AngleLimit, ConstrainedDelaunayTriangulation, Point2, PositionInTriangulation,
    RefinementParameters, Triangulation,
};

/// Points closer than this are one, in mm.
const SAME: f64 = 0.01;

/// A triangulation with its edges, each from the lower to the higher point.
#[derive(Debug, Clone, Default)]
pub struct Flat {
    pub points: Vec<Point>,
    pub triangles: Vec<[usize; 3]>,
    pub edges: Vec<[usize; 2]>,
    /// Edges of each triangle, from its first to its second point, second to third, third to first.
    pub sides: Vec<[usize; 3]>,
}

/// What of an outline is in a box.
#[must_use]
pub fn clip(outline: &[Point], low: Point, high: Point) -> Vec<Point> {
    let mut out = outline.to_vec();
    for (k, limit, sign) in [
        (0, low[0], 1.0),
        (0, high[0], -1.0),
        (1, low[1], 1.0),
        (1, high[1], -1.0),
    ] {
        let inside = |p: &Point| (p[k] - limit) * sign >= 0.0;
        let mut next = Vec::with_capacity(out.len() + 4);
        for (i, p) in out.iter().enumerate() {
            let q = &out[(i + 1) % out.len()];
            if inside(p) {
                next.push(*p);
            }
            if inside(p) != inside(q) {
                let t = (limit - p[k]) / (q[k] - p[k]);
                let mut cut = [p[0] + t * (q[0] - p[0]), p[1] + t * (q[1] - p[1])];
                cut[k] = limit;
                next.push(cut);
            }
        }
        out = next;
    }
    out
}

type Mesh = ConstrainedDelaunayTriangulation<Point2<f64>>;

impl Flat {
    /// Triangles in a box, with sides no longer than about `size` at each place. None if an outline
    /// is broken.
    #[must_use]
    pub fn new(
        low: Point,
        high: Point,
        outlines: &[Vec<Point>],
        size: &dyn Fn(Point) -> f64,
    ) -> Option<Self> {
        let frame = vec![low, [high[0], low[1]], high, [low[0], high[1]]];
        let mut lines = Lines::default();
        for outline in std::iter::once(&frame).chain(outlines) {
            let on: Vec<usize> = outline.iter().map(|p| lines.point(*p)).collect();
            for (k, &a) in on.iter().enumerate() {
                lines.join(a, on[(k + 1) % on.len()]);
            }
        }
        lines.cross();
        let mut mesh = Mesh::new();
        let mut handles = Vec::new();
        for p in &lines.points {
            handles.push(mesh.insert(Point2::new(p[0], p[1])).ok()?);
        }
        for &(a, b) in &lines.ends {
            let (p, q) = (lines.points[a], lines.points[b]);
            let length = apart(p, q);
            let on = |at: f64| [0, 1].map(|k| p[k] + (q[k] - p[k]) * at / length);
            // From both ends to the middle, as long as the finer of here and there asks.
            let mut steps = vec![0.0];
            let mut at = 0.0;
            while at < length {
                let step = size(on(at)).min(size(on((at + size(on(at))).min(length))));
                at += step;
                steps.push(at);
            }
            let stretch = length / at;
            let mut before = handles[a];
            let count = steps.len();
            for (k, step) in steps.into_iter().enumerate().skip(1) {
                let next = if k + 1 == count {
                    handles[b]
                } else {
                    let p = on(step * stretch);
                    mesh.insert(Point2::new(p[0], p[1])).ok()?
                };
                if before != next && mesh.can_add_constraint(before, next) {
                    mesh.add_constraint(before, next);
                }
                before = next;
            }
        }
        // Points of a quadtree as fine as asked.
        let side = (high[0] - low[0]).max(high[1] - low[1]);
        let mut squares = vec![(low, side)];
        let mut middles = Vec::new();
        while let Some((at, side)) = squares.pop() {
            let middle = [at[0] + side / 2.0, at[1] + side / 2.0];
            if side > size(middle) * 1.1 {
                let h = side / 2.0;
                squares.extend(
                    [[0.0, 0.0], [h, 0.0], [0.0, h], [h, h]]
                        .map(|d| ([at[0] + d[0], at[1] + d[1]], h)),
                );
            } else {
                middles.push((middle, side));
            }
        }
        for (p, side) in middles {
            if (0..2).any(|k| p[k] < low[k] + side * 0.4 || p[k] > high[k] - side * 0.4) {
                continue;
            }
            let at = Point2::new(p[0], p[1]);
            let around: Vec<Point2<f64>> = match mesh.locate(at) {
                PositionInTriangulation::OnFace(f) => {
                    mesh.face(f).vertices().map(|v| v.position()).to_vec()
                }
                PositionInTriangulation::OnEdge(e) => mesh
                    .directed_edge(e)
                    .vertices()
                    .map(|v| v.position())
                    .to_vec(),
                _ => continue,
            };
            let far = |q: &Point2<f64>| (q.x - p[0]).hypot(q.y - p[1]);
            if around.iter().all(|q| far(q) > 0.6 * side) {
                mesh.insert(at).ok()?;
            }
        }
        mesh.refine(
            RefinementParameters::new()
                .with_angle_limit(AngleLimit::from_deg(22.0))
                .with_max_additional_vertices(mesh.num_vertices() * 2),
        );
        let mut out = Self {
            points: mesh
                .vertices()
                .map(|v| [v.position().x, v.position().y])
                .collect(),
            ..Self::default()
        };
        let mut known = HashMap::new();
        for face in mesh.inner_faces() {
            let corners = face.vertices().map(|v| v.index());
            let middle = |k: usize| corners.iter().map(|&c| out.points[c][k]).sum::<f64>() / 3.0;
            if (0..2).any(|k| middle(k) < low[k] || middle(k) > high[k]) {
                continue;
            }
            let sides = [(0, 1), (1, 2), (2, 0)].map(|(a, b)| {
                let (a, b) = (corners[a].min(corners[b]), corners[a].max(corners[b]));
                *known.entry((a, b)).or_insert_with(|| {
                    out.edges.push([a, b]);
                    out.edges.len() - 1
                })
            });
            out.triangles.push(corners);
            out.sides.push(sides);
        }
        Some(out)
    }

    #[must_use]
    pub fn middle(&self, triangle: usize) -> Point {
        let c = self.triangles[triangle].map(|p| self.points[p]);
        [0, 1].map(|k| (c[0][k] + c[1][k] + c[2][k]) / 3.0)
    }
}

fn apart(p: Point, q: Point) -> f64 {
    (p[0] - q[0]).hypot(p[1] - q[1])
}

/// Outlines as lines that meet only at their ends.
#[derive(Default)]
struct Lines {
    points: Vec<Point>,
    /// Points by squares of [`SAME`].
    places: HashMap<(i64, i64), Vec<usize>>,
    ends: BTreeSet<(usize, usize)>,
}

impl Lines {
    /// The point there, or a new one.
    fn point(&mut self, p: Point) -> usize {
        #[allow(clippy::cast_possible_truncation)]
        let [x, y] = p.map(|v| (v / SAME).floor() as i64);
        let around = (-1..=1).flat_map(|i| (-1..=1).map(move |j| (x + i, y + j)));
        let near = around
            .filter_map(|s| self.places.get(&s))
            .flatten()
            .copied()
            .filter(|&k| apart(self.points[k], p) < SAME)
            .min_by(|&a, &b| apart(self.points[a], p).total_cmp(&apart(self.points[b], p)));
        near.unwrap_or_else(|| {
            self.points.push(p);
            self.places
                .entry((x, y))
                .or_default()
                .push(self.points.len() - 1);
            self.points.len() - 1
        })
    }

    fn join(&mut self, a: usize, b: usize) {
        if a != b {
            self.ends.insert((a.min(b), a.max(b)));
        }
    }

    /// Cut lines where they cross, and where a point is on them. A cut moves them a little, so look again.
    fn cross(&mut self) {
        for _ in 0..8 {
            let all: Vec<(usize, usize)> = self.ends.iter().copied().collect();
            let mut cuts: Vec<Vec<(f64, usize)>> = vec![Vec::new(); all.len()];
            for (i, &(a, b)) in all.iter().enumerate() {
                let (p, q) = (self.points[a], self.points[b]);
                let d = [q[0] - p[0], q[1] - p[1]];
                let long = d[0] * d[0] + d[1] * d[1];
                for (j, &(e, f)) in all.iter().enumerate().skip(i + 1) {
                    if [a, b].contains(&e) || [a, b].contains(&f) {
                        continue;
                    }
                    let (r, s) = (self.points[e], self.points[f]);
                    let is_apart = |k: usize| {
                        p[k].max(q[k]) + SAME < r[k].min(s[k])
                            || r[k].max(s[k]) + SAME < p[k].min(q[k])
                    };
                    if is_apart(0) || is_apart(1) {
                        continue;
                    }
                    let c = [s[0] - r[0], s[1] - r[1]];
                    let turn = d[0] * c[1] - d[1] * c[0];
                    let from = [r[0] - p[0], r[1] - p[1]];
                    let t = (from[0] * c[1] - from[1] * c[0]) / turn;
                    let u = (from[0] * d[1] - from[1] * d[0]) / turn;
                    if t > 0.0 && t < 1.0 && u > 0.0 && u < 1.0 {
                        let at = self.point([p[0] + t * d[0], p[1] + t * d[1]]);
                        cuts[i].push((t, at));
                        cuts[j].push((u, at));
                    }
                }
                for (k, m) in self.points.iter().enumerate() {
                    let t = ((m[0] - p[0]) * d[0] + (m[1] - p[1]) * d[1]) / long;
                    let foot = [p[0] + t * d[0], p[1] + t * d[1]];
                    if k != a && k != b && t > 0.0 && t < 1.0 && apart(foot, *m) < SAME {
                        cuts[i].push((t, k));
                    }
                }
            }
            if cuts
                .iter()
                .zip(&all)
                .all(|(c, e)| c.iter().all(|c| c.1 == e.0 || c.1 == e.1))
            {
                return;
            }
            self.ends.clear();
            for (mut cut, (a, b)) in cuts.into_iter().zip(all) {
                cut.sort_by(|x, y| x.0.total_cmp(&y.0));
                let mut before = a;
                for (_, k) in cut {
                    self.join(before, k);
                    before = k;
                }
                self.join(before, b);
            }
        }
    }
}
