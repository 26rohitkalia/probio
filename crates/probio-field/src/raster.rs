//! Copper drawn onto a uniform grid, as nodes and the metal that joins them.

use crate::Point;

/// Each cell is looked at in this many places both ways, so that a conductor narrower than a cell
/// still counts for its real width.
pub(crate) const FINE: usize = 8;
const NONE: u32 = u32::MAX;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grid {
    pub origin: Point,
    pub pitch: f64,
    pub nx: usize,
    pub ny: usize,
}

impl Grid {
    /// A grid over a box, no finer than `pitch` and of no more than `most` cells a layer.
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn over(low: Point, high: Point, pitch: f64, most: usize) -> Self {
        let size = [0, 1].map(|k| (high[k] - low[k]).max(pitch));
        let pitch = pitch.max((size[0] * size[1] / most.max(1) as f64).sqrt());
        let count = size.map(|s| (s / pitch).ceil().max(1.0) as usize);
        // What is left over goes to both sides.
        let origin = [0, 1].map(|k| (low[k] + high[k] - count[k] as f64 * pitch) / 2.0);
        Self {
            origin,
            pitch,
            nx: count[0],
            ny: count[1],
        }
    }

    #[must_use]
    pub fn middle(&self, x: usize, y: usize) -> Point {
        [
            self.origin[0] + (x as f64 + 0.5) * self.pitch,
            self.origin[1] + (y as f64 + 0.5) * self.pitch,
        ]
    }
}

/// A sheet of copper.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layer {
    /// Of its middle.
    pub depth: f64,
    pub thickness: f64,
    pub ohm_mm: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outline {
    /// Inside by the even-odd rule.
    Polygon(Vec<Point>),
    /// With round ends.
    Line { from: Point, to: Point, width: f64 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    pub net: u32,
    pub layer: usize,
    pub outline: Outline,
}

/// A plated hole.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Barrel {
    pub net: u32,
    pub at: Point,
    pub radius: f64,
    /// Of the copper on its wall. As much as its radius if it is filled.
    pub wall: f64,
    /// First and last layer it joins.
    pub layers: (usize, usize),
}

/// Copper of one net in one cell of one layer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Node {
    pub net: u32,
    pub layer: u32,
    pub x: u32,
    pub y: u32,
    /// How much of the cell is copper of this net.
    pub fill: f64,
    /// Middle of that copper from the middle of the cell, and the sides of a rectangle that is
    /// spread out as much, all in cells.
    pub aside: Point,
    pub sides: Point,
}

/// Copper from a node to the next one along a row (`x`) or a column (`y`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Link {
    pub from: u32,
    pub to: u32,
    pub along_x: bool,
    /// How much of the width of a cell it has.
    pub share: f64,
    /// How far its middle is from the middle of the cell, in cells.
    pub aside: f64,
}

/// Metal from a node to the one under it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Riser {
    pub from: u32,
    pub to: u32,
    /// What a millimetre of it resists.
    pub ohm_per_mm: f64,
    /// Radius of a thin wire with the same field.
    pub radius: f64,
    /// Pieces above each other in one hole have the same number.
    pub column: u32,
}

#[derive(Debug, Clone)]
pub struct Conductors {
    pub grid: Grid,
    pub layers: Vec<Layer>,
    /// By layer, row and column.
    pub nodes: Vec<Node>,
    pub links: Vec<Link>,
    pub risers: Vec<Riser>,
    /// Where the nodes of a cell start, by layer, row and column.
    first: Vec<u32>,
}

/// Net at every fine cell of a layer.
struct Canvas<'a> {
    grid: &'a Grid,
    fine: f64,
    w: usize,
    h: usize,
    nets: Vec<u32>,
}

impl Canvas<'_> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn span(&self, k: usize, from: f64, to: f64) -> std::ops::Range<usize> {
        let limit = if k == 0 { self.w } else { self.h };
        let at = |v: f64| {
            ((v - self.grid.origin[k]) / self.fine - 0.5)
                .ceil()
                .clamp(0.0, limit as f64) as usize
        };
        at(from)..at(to)
    }

    fn middle(&self, k: usize, i: usize) -> f64 {
        self.grid.origin[k] + (i as f64 + 0.5) * self.fine
    }

    fn set(&mut self, row: usize, columns: std::ops::Range<usize>, net: u32) {
        for n in &mut self.nets[row * self.w + columns.start..row * self.w + columns.end] {
            // Copper of two nets never overlaps on a board that can be made. The first one stays.
            if *n == NONE {
                *n = net;
            }
        }
    }

    fn draw(&mut self, net: u32, outline: &Outline) {
        match outline {
            Outline::Polygon(points) => {
                if points.len() < 3 {
                    return;
                }
                let (low, high) = points
                    .iter()
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), p| {
                        (l.min(p[1]), h.max(p[1]))
                    });
                let rows = self.span(1, low, high);
                let mut crossings: Vec<Vec<f64>> = vec![Vec::new(); rows.len()];
                let mut before = points[points.len() - 1];
                for &p in points {
                    let (a, b) = if before[1] < p[1] {
                        (before, p)
                    } else {
                        (p, before)
                    };
                    for row in self.span(1, a[1], b[1]) {
                        let y = self.middle(1, row);
                        let x = a[0] + (b[0] - a[0]) * (y - a[1]) / (b[1] - a[1]);
                        crossings[row - rows.start].push(x);
                    }
                    before = p;
                }
                for (row, line) in rows.zip(&mut crossings) {
                    line.sort_by(f64::total_cmp);
                    for pair in line.chunks_exact(2) {
                        let columns = self.span(0, pair[0], pair[1]);
                        if !columns.is_empty() {
                            self.set(row, columns, net);
                        }
                    }
                }
            }
            Outline::Line { from, to, width } => {
                // Never so thin that it falls between two places.
                let r = (width / 2.0).max(self.fine * 0.71);
                let d = [to[0] - from[0], to[1] - from[1]];
                let long2 = d[0] * d[0] + d[1] * d[1];
                for row in self.span(1, from[1].min(to[1]) - r, from[1].max(to[1]) + r) {
                    let y = self.middle(1, row);
                    let is_on = |x: f64| {
                        let k = if long2 > 0.0 {
                            (((x - from[0]) * d[0] + (y - from[1]) * d[1]) / long2).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        (x - from[0] - k * d[0]).hypot(y - from[1] - k * d[1]) <= r
                    };
                    let columns = self.span(0, from[0].min(to[0]) - r, from[0].max(to[0]) + r);
                    // It is convex, so what it covers of a row is one stretch.
                    let first = columns.clone().find(|&c| is_on(self.middle(0, c)));
                    let last = columns.rev().find(|&c| is_on(self.middle(0, c)));
                    if let (Some(a), Some(b)) = (first, last) {
                        self.set(row, a..b + 1, net);
                    }
                }
            }
        }
    }
}

fn small(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl Conductors {
    /// Shapes outside the grid are left out. Where two overlap, the first one counts.
    #[must_use]
    pub fn new(grid: Grid, layers: Vec<Layer>, shapes: &[Shape], barrels: &[Barrel]) -> Self {
        let (nx, ny) = (grid.nx, grid.ny);
        let cells = nx * ny;
        let mut nodes: Vec<Node> = Vec::new();
        let mut links = Vec::new();
        let mut first = Vec::with_capacity(cells * layers.len() + 1);
        for l in 0..layers.len() {
            let mut canvas = Canvas {
                grid: &grid,
                fine: grid.pitch / FINE as f64,
                w: nx * FINE,
                h: ny * FINE,
                nets: vec![NONE; cells * FINE * FINE],
            };
            for b in barrels
                .iter()
                .filter(|b| (b.layers.0..=b.layers.1).contains(&l))
            {
                let disc = Outline::Line {
                    from: b.at,
                    to: b.at,
                    width: 2.0 * b.radius,
                };
                canvas.draw(b.net, &disc);
            }
            for s in shapes.iter().filter(|s| s.layer == l) {
                canvas.draw(s.net, &s.outline);
            }
            let (w, nets) = (canvas.w, canvas.nets);
            let start = first.len();
            for y in 0..ny {
                for x in 0..nx {
                    first.push(small(nodes.len()));
                    let mine = nodes.len();
                    for i in 0..FINE * FINE {
                        let net = nets[(y * FINE + i / FINE) * w + x * FINE + i % FINE];
                        if net == NONE {
                            continue;
                        }
                        let at = [i % FINE, i / FINE].map(|k| (k as f64 + 0.5) / FINE as f64 - 0.5);
                        let squares = at.map(|v| v * v);
                        match nodes[mine..].iter_mut().find(|n| n.net == net) {
                            Some(n) => {
                                n.fill += 1.0;
                                for k in 0..2 {
                                    n.aside[k] += at[k];
                                    n.sides[k] += squares[k];
                                }
                            }
                            None => nodes.push(Node {
                                net,
                                layer: small(l),
                                x: small(x),
                                y: small(y),
                                fill: 1.0,
                                aside: at,
                                sides: squares,
                            }),
                        }
                    }
                    // Sums so far. Now what they say.
                    for n in &mut nodes[mine..] {
                        for k in 0..2 {
                            n.aside[k] /= n.fill;
                            let spread = n.sides[k] / n.fill - n.aside[k] * n.aside[k];
                            let one = (FINE * FINE) as f64;
                            n.sides[k] = (12.0 * spread + 1.0 / one).sqrt();
                        }
                        n.fill /= (FINE * FINE) as f64;
                    }
                }
            }
            first.push(small(nodes.len()));
            let node = |x: usize, y: usize, net: u32| {
                let at = start + y * nx + x;
                (first[at]..first[at + 1]).find(|&n| nodes[n as usize].net == net)
            };
            let mut join = |a: (usize, usize), b: (usize, usize), along_x: bool| {
                // The two rows of fine cells that face each other.
                let mut seen: [(u32, f64, f64); FINE] = [(NONE, 0.0, 0.0); FINE];
                for k in 0..FINE {
                    let (p, q) = if along_x {
                        let row = (a.1 * FINE + k) * w;
                        (row + b.0 * FINE - 1, row + b.0 * FINE)
                    } else {
                        let column = a.0 * FINE + k;
                        ((b.1 * FINE - 1) * w + column, b.1 * FINE * w + column)
                    };
                    if nets[p] != NONE && nets[p] == nets[q] {
                        let spot = seen.iter_mut().find(|s| s.0 == nets[p] || s.0 == NONE);
                        if let Some(s) = spot {
                            *s = (nets[p], s.1 + 1.0, s.2 + k as f64 + 0.5);
                        }
                    }
                }
                for (net, count, places) in seen.into_iter().filter(|s| s.0 != NONE) {
                    if let (Some(from), Some(to)) = (node(a.0, a.1, net), node(b.0, b.1, net)) {
                        links.push(Link {
                            from,
                            to,
                            along_x,
                            share: count / FINE as f64,
                            aside: places / count / FINE as f64 - 0.5,
                        });
                    }
                }
            };
            for y in 0..ny {
                for x in 0..nx {
                    if x + 1 < nx {
                        join((x, y), (x + 1, y), true);
                    }
                    if y + 1 < ny {
                        join((x, y), (x, y + 1), false);
                    }
                }
            }
            first.pop();
        }
        first.push(small(nodes.len()));
        let mut all = Self {
            grid,
            layers,
            nodes,
            links,
            risers: Vec::new(),
            first,
        };
        all.add_barrels(barrels);
        all
    }

    fn add_barrels(&mut self, barrels: &[Barrel]) {
        let h = self.grid.pitch;
        let mut columns = 0;
        for b in barrels {
            // A hole wider than a cell stands on all cells it covers.
            let mut spots = self.cells_near(b.at, b.radius);
            let is_wide = spots.len() > 1 && b.radius > h;
            if !is_wide {
                spots = self.cells_around(b);
            }
            let wall = b.wall.min(b.radius);
            let area = std::f64::consts::PI * (2.0 * b.radius - wall) * wall;
            let radius = if is_wide {
                0.447 * h
            } else {
                radius_of_each(&spots, b.radius.min(h) / h) * h
            };
            for &(x, y) in &spots {
                for l in b.layers.0..b.layers.1.min(self.layers.len().saturating_sub(1)) {
                    let (Some(from), Some(to)) =
                        (self.node(l, x, y, b.net), self.node(l + 1, x, y, b.net))
                    else {
                        continue;
                    };
                    let ohm = (self.layers[l].ohm_mm + self.layers[l + 1].ohm_mm) / 2.0;
                    self.risers.push(Riser {
                        from,
                        to,
                        ohm_per_mm: ohm / area * spots.len() as f64,
                        radius,
                        column: columns,
                    });
                }
                columns += 1;
            }
        }
    }

    /// Where a hole narrower than a cell stands: the cell it is in, with those beside it that it is
    /// about as close to, so that the middle of them all is hardly off its own. Only where the
    /// copper it joins is there as well.
    fn cells_around(&self, b: &Barrel) -> Vec<(usize, usize)> {
        let Some(&home) = self.cells_near(b.at, 0.0).first() else {
            return Vec::new();
        };
        let last = b.layers.1.min(self.layers.len().saturating_sub(1));
        let on = |(x, y): (usize, usize)| {
            let layers = b.layers.0..=last;
            layers.map(move |l| self.node(l, x, y, b.net).is_some())
        };
        let mut spots = self.cells_near(b.at, 0.75 * self.grid.pitch);
        spots.retain(|&s| s != home && on(home).zip(on(s)).all(|(home, there)| there || !home));
        spots.push(home);
        spots
    }

    /// Cells whose middle is within `reach` of a point, or the one it is in if `reach` is 0.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn cells_near(&self, at: Point, reach: f64) -> Vec<(usize, usize)> {
        let g = &self.grid;
        let place = [0, 1].map(|k| (at[k] - g.origin[k]) / g.pitch);
        let limit = [g.nx, g.ny];
        if reach <= 0.0 {
            let inside = (0..2).all(|k| place[k] >= 0.0 && place[k] < limit[k] as f64);
            return if inside {
                vec![(place[0] as usize, place[1] as usize)]
            } else {
                Vec::new()
            };
        }
        let r = reach / g.pitch;
        let span = |k: usize| {
            let clamp = |v: f64| v.clamp(0.0, limit[k] as f64) as usize;
            clamp((place[k] - r).floor())..clamp((place[k] + r).ceil())
        };
        span(1)
            .flat_map(|y| span(0).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                (x as f64 + 0.5 - place[0]).hypot(y as f64 + 0.5 - place[1]) <= r + 1e-9
            })
            .collect()
    }

    /// All nodes in a cell.
    pub(crate) fn nodes_in(&self, layer: usize, x: usize, y: usize) -> std::ops::Range<usize> {
        let at = (layer * self.grid.ny + y) * self.grid.nx + x;
        self.first[at] as usize..self.first[at + 1] as usize
    }

    /// The node of a net in a cell.
    #[must_use]
    pub fn node(&self, layer: usize, x: usize, y: usize, net: u32) -> Option<u32> {
        if x >= self.grid.nx || y >= self.grid.ny || layer >= self.layers.len() {
            return None;
        }
        let at = (layer * self.grid.ny + y) * self.grid.nx + x;
        (self.first[at]..self.first[at + 1]).find(|&n| self.nodes[n as usize].net == net)
    }

    /// Nodes of a net on a layer whose middle passes a test, near a point.
    #[must_use]
    pub fn nodes_near(
        &self,
        net: u32,
        layer: usize,
        at: Point,
        reach: f64,
        test: impl Fn(Point) -> bool,
    ) -> Vec<u32> {
        let mut found: Vec<u32> = self
            .cells_near(at, reach.max(self.grid.pitch))
            .into_iter()
            .filter(|&(x, y)| test(self.grid.middle(x, y)))
            .filter_map(|(x, y)| self.node(layer, x, y, net))
            .collect();
        if found.is_empty() {
            // Smaller than a cell: the one it is in, or the nearest with copper of this net.
            let mut near = self.cells_near(at, 2.0 * self.grid.pitch);
            let away = |&(x, y): &(usize, usize)| {
                let p = self.grid.middle(x, y);
                (p[0] - at[0]).hypot(p[1] - at[1])
            };
            near.sort_by(|a, b| away(a).total_cmp(&away(b)));
            found.extend(
                near.into_iter()
                    .find_map(|(x, y)| self.node(layer, x, y, net)),
            );
        }
        found
    }
}

/// Radius of each of several rods, a cell apart, that act like a single one of `whole` together. In
/// cells.
fn radius_of_each(spots: &[(usize, usize)], whole: f64) -> f64 {
    let n = spots.len() as f64;
    let mut apart = 0.0;
    for (k, a) in spots.iter().enumerate() {
        for b in &spots[..k] {
            apart += 2.0
                * (a.0.abs_diff(b.0) as f64)
                    .hypot(a.1.abs_diff(b.1) as f64)
                    .ln();
        }
    }
    (n * whole.ln() - apart / n.max(1.0)).exp().max(0.005)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOIL: Layer = Layer {
        depth: 0.0,
        thickness: 0.035,
        ohm_mm: 1.75e-5,
    };

    fn line(net: u32, from: Point, to: Point, width: f64) -> Shape {
        Shape {
            net,
            layer: 0,
            outline: Outline::Line { from, to, width },
        }
    }

    #[test]
    fn copper_counts_for_its_area() {
        let grid = Grid::over([0.0, 0.0], [10.0, 6.0], 0.2, 1 << 20);
        let shapes = [Shape {
            net: 3,
            layer: 0,
            outline: Outline::Polygon(vec![[1.0, 1.0], [9.0, 1.0], [9.0, 5.0], [1.0, 5.0]]),
        }];
        let c = Conductors::new(grid, vec![FOIL], &shapes, &[]);
        let area: f64 = c.nodes.iter().map(|n| n.fill * 0.04).sum();
        assert!((area - 32.0).abs() < 1e-9, "{area}");
        assert!(c.links.iter().all(|l| (l.share - 1.0).abs() < 1e-9));
    }

    #[test]
    fn two_nets_in_one_cell_stay_apart() {
        // Tracks 0.15 mm wide with a gap of 0.15 mm, on cells of 0.5 mm.
        let grid = Grid::over([0.0, 0.0], [5.0, 1.0], 0.5, 1 << 20);
        let shapes = [
            line(1, [0.0, 0.10], [5.0, 0.10], 0.15),
            line(2, [0.0, 0.40], [5.0, 0.40], 0.15),
        ];
        let c = Conductors::new(grid, vec![FOIL], &shapes, &[]);
        assert_eq!(c.nodes.iter().filter(|n| n.net == 1).count(), 10);
        assert_eq!(c.nodes.iter().filter(|n| n.net == 2).count(), 10);
        for l in &c.links {
            assert_eq!(c.nodes[l.from as usize].net, c.nodes[l.to as usize].net);
        }
    }

    #[test]
    fn a_thin_line_is_never_broken() {
        let grid = Grid::over([0.0, 0.0], [20.0, 20.0], 0.5, 1 << 20);
        let shapes = [line(1, [1.0, 1.3], [19.0, 14.7], 0.05)];
        let c = Conductors::new(grid, vec![FOIL], &shapes, &[]);
        // Everything can be reached from the first node.
        let mut seen = vec![false; c.nodes.len()];
        let mut stack = vec![0_u32];
        while let Some(n) = stack.pop() {
            if std::mem::replace(&mut seen[n as usize], true) {
                continue;
            }
            stack.extend(c.links.iter().filter_map(|l| {
                (l.from == n)
                    .then_some(l.to)
                    .or((l.to == n).then_some(l.from))
            }));
        }
        assert!(seen.iter().all(|s| *s));
    }

    #[test]
    fn a_via_joins_the_layers_it_passes() {
        let grid = Grid::over([0.0, 0.0], [4.0, 4.0], 0.25, 1 << 20);
        let layers = vec![FOIL; 4];
        let hole = |radius| Barrel {
            net: 1,
            at: [2.0, 2.0],
            radius,
            wall: 0.025,
            layers: (1, 3),
        };
        let small = Conductors::new(grid, layers.clone(), &[], &[hole(0.1)]);
        // In a corner between four cells it stands on all of them, in the middle of one on that.
        assert_eq!(small.risers.len(), 8);
        let middle = Barrel {
            at: [2.125, 2.125],
            ..hole(0.1)
        };
        let one = Conductors::new(grid, layers.clone(), &[], &[middle]);
        assert_eq!(one.risers.len(), 2);
        assert!((one.risers[0].radius - 0.1).abs() < 1e-9);
        let wide = Conductors::new(grid, layers, &[], &[hole(0.6)]);
        assert!(wide.risers.len() > 20);
        // The metal is the same, however many cells it is shared between.
        let total = |c: &Conductors| c.risers.iter().map(|r| 1.0 / r.ohm_per_mm).sum::<f64>();
        let area = |r: f64| std::f64::consts::PI * (2.0 * r - 0.025) * 0.025;
        assert!((total(&wide) / total(&small) - area(0.6) / area(0.1)).abs() < 1e-9);
    }
}
