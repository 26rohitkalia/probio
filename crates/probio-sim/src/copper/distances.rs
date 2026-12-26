//! How far copper is from other copper: over the surface of the board (creepage) and through the
//! air (clearance).
//!
//! The way over the surface goes around cut-outs and holes, and over an edge to the other side. It
//! is exact: a shortest way is straight except where it touches a corner of the board, so corners,
//! copper and straight lines between them are all there is to search. Over an edge, the side of the
//! board is unrolled into the plane, where the way is straight as well.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};

use probio_kicad::layout::{distance, BoardLayout, Point};
use serde::Serialize;

use super::room::off_line;

/// Side of a square that things are sorted into, in millimetres.
const CELL_MM: f64 = 2.0;
/// Two points closer than this are one.
const SAME_MM: f64 = 1e-6;
/// Ends of the lines of an outline may be this far apart.
const JOINED_MM: f64 = 0.01;
/// The search begins with ways up to here, and doubles that until it finds one.
const FIRST_MM: f64 = 1.5;

/// A point on the surface of the board.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct On {
    pub at: Point,
    pub back: bool,
}

/// The shortest way between two pieces of copper.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Way {
    pub mm: f64,
    /// Where it runs. Between two points on different sides it goes over the edge.
    pub points: Vec<On>,
    /// The nets it joins, by index.
    pub nets: [usize; 2],
}

/// Both distances between two groups of nets.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Apart {
    pub creepage: Option<Way>,
    pub clearance: Option<Way>,
}

/// What a [`Piece`] belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Of {
    Net(usize),
    /// Copper without a net, by number. A way crosses it for nothing.
    Loose(usize),
    /// A corner of the board, by number.
    Corner(usize),
}

/// A line of copper with round ends, or a point.
#[derive(Debug, Clone, Copy)]
struct Piece {
    a: Point,
    b: Point,
    radius: f64,
    back: bool,
    of: Of,
}

/// A side of the board, standing on a line of its outline.
#[derive(Debug, Clone, Copy)]
struct Wall {
    a: Point,
    b: Point,
    /// Along it and onto the board, both of length 1.
    dir: Point,
    inward: Point,
    /// From the start of its outline.
    along: f64,
    of: usize,
}

/// A closed outline: its first and last wall, and its length.
#[derive(Debug, Clone, Copy)]
struct Ring {
    first: usize,
    last: usize,
    long: f64,
    /// A cut-out whose corners all stick into the board. No way leaves it and comes back to it.
    is_convex: bool,
}

#[derive(Debug, Default)]
struct Grid(HashMap<(i64, i64), Vec<usize>>);

#[allow(clippy::cast_possible_truncation)]
fn cell(v: f64) -> i64 {
    (v / CELL_MM).floor() as i64
}

impl Grid {
    fn add(&mut self, index: usize, a: Point, b: Point, reach: f64) {
        let span = |k: usize| (cell(a[k].min(b[k]) - reach), cell(a[k].max(b[k]) + reach));
        let ((x0, x1), (y0, y1)) = (span(0), span(1));
        // A long line at an angle passes few of the squares around it.
        let far = reach + CELL_MM;
        for x in x0..=x1 {
            for y in y0..=y1 {
                #[allow(clippy::cast_precision_loss)]
                let middle = [(x as f64 + 0.5) * CELL_MM, (y as f64 + 0.5) * CELL_MM];
                if (x1 - x0).min(y1 - y0) < 2 || off_line(middle, a, b) <= far {
                    self.0.entry((x, y)).or_default().push(index);
                }
            }
        }
    }

    /// Everything that may be within `reach` of a line, each once.
    fn near(&self, a: Point, b: Point, reach: f64, out: &mut Vec<usize>) {
        out.clear();
        for x in cell(a[0].min(b[0]) - reach)..=cell(a[0].max(b[0]) + reach) {
            for y in cell(a[1].min(b[1]) - reach)..=cell(a[1].max(b[1]) + reach) {
                out.extend(self.0.get(&(x, y)).into_iter().flatten());
            }
        }
        out.sort_unstable();
        out.dedup();
    }
}

fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1]]
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn cross(a: Point, b: Point) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn on(a: Point, b: Point, k: f64) -> Point {
    [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k]
}

/// The place on a line that is closest to a point.
fn nearest(p: Point, a: Point, b: Point) -> Point {
    let d = sub(b, a);
    let len2 = dot(d, d);
    if len2 < 1e-18 {
        return a;
    }
    on(a, b, (dot(sub(p, a), d) / len2).clamp(0.0, 1.0))
}

/// The places on two lines that are closest to each other.
fn closest(a: Point, b: Point, c: Point, d: Point) -> (Point, Point) {
    let (u, v) = (sub(b, a), sub(d, c));
    let turn = cross(u, v);
    if turn.abs() > 1e-12 {
        let k = cross(sub(c, a), v) / turn;
        let m = cross(sub(c, a), u) / turn;
        if (0.0..=1.0).contains(&k) && (0.0..=1.0).contains(&m) {
            let p = on(a, b, k);
            return (p, p);
        }
    }
    [
        (a, nearest(a, c, d)),
        (b, nearest(b, c, d)),
        (nearest(c, a, b), c),
        (nearest(d, a, b), d),
    ]
    .into_iter()
    .min_by(|x, y| distance(x.0, x.1).total_cmp(&distance(y.0, y.1)))
    .unwrap_or((a, c))
}

/// Closest places on the rims of two round lines, and the distance. 0 if they touch.
fn rims(a: &Piece, b: &Piece) -> (Point, Point, f64) {
    let (p, q) = closest(a.a, a.b, b.a, b.b);
    let mm = distance(p, q);
    if mm <= a.radius + b.radius {
        return (p, p, 0.0);
    }
    (
        on(p, q, a.radius / mm),
        on(q, p, b.radius / mm),
        mm - a.radius - b.radius,
    )
}

/// Lines and arcs joined end to end.
fn closed(edges: &[Vec<Point>]) -> Vec<Vec<Point>> {
    let mut left: Vec<Vec<Point>> = edges.to_vec();
    let mut out = Vec::new();
    while let Some(mut ring) = left.pop() {
        loop {
            let (first, last) = (ring[0], ring[ring.len() - 1]);
            if ring.len() > 3 && distance(first, last) < JOINED_MM {
                ring.pop();
                out.push(ring);
                break;
            }
            let next = left.iter().position(|e| {
                distance(e[0], last) < JOINED_MM || distance(e[e.len() - 1], last) < JOINED_MM
            });
            let Some(next) = next else { break };
            let mut more = left.swap_remove(next);
            if distance(more[0], last) >= JOINED_MM {
                more.reverse();
            }
            ring.extend(more.into_iter().skip(1));
        }
    }
    for ring in &mut out {
        ring.dedup_by(|a, b| distance(*a, *b) < SAME_MM);
    }
    out.retain(|r| r.len() > 2);
    out
}

/// The surface of a board, ready to be asked for distances.
#[derive(Debug)]
pub struct Surface {
    walls: Vec<Wall>,
    walls_near: Grid,
    rings: Vec<Ring>,
    corners: Vec<Point>,
    /// By corner: a way over the surface may bend here.
    bends: Vec<bool>,
    pieces: Vec<Piece>,
    near: Grid,
    thickness: f64,
    /// Cut-outs narrower than this do not count.
    groove: f64,
}

/// From the outside of one outer layer to that of the other.
fn thickness(board: &BoardLayout) -> f64 {
    let (Some(first), Some(last)) = (board.layers.first(), board.layers.last()) else {
        return 1.6;
    };
    let copper = if board.has_stackup {
        (first.thickness_mm + last.thickness_mm) / 2.0
    } else {
        0.0
    };
    last.depth_mm - first.depth_mm + copper
}

#[derive(PartialEq)]
struct Next(f64, usize);
impl Eq for Next {}
impl PartialOrd for Next {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Next {
    fn cmp(&self, other: &Self) -> Ordering {
        other.0.total_cmp(&self.0).then(other.1.cmp(&self.1))
    }
}

/// How something was reached: from what, and over which places.
type Step = (usize, Vec<On>);

/// What a search knows so far.
struct Search {
    mm: Vec<f64>,
    from: Vec<Option<Step>>,
    open: BinaryHeap<Next>,
    bound: f64,
    best: Option<usize>,
    /// No less than this is left from each piece to what is looked for.
    left: Vec<f64>,
}

impl Search {
    /// Whether getting somewhere after `mm` can be part of a shorter way.
    fn helps(&self, to: usize, mm: f64) -> bool {
        mm < self.mm[to] - 1e-12 && mm + self.left[to] <= self.bound
    }

    fn offer(&mut self, to: usize, mm: f64, step: Step, is_target: bool) {
        if self.helps(to, mm) {
            self.mm[to] = mm;
            self.from[to] = Some(step);
            self.open.push(Next(mm, to));
            if is_target {
                self.bound = mm;
                self.best = Some(to);
            }
        }
    }
}

impl Surface {
    /// `groove_mm` is the width that a cut-out needs to count.
    #[must_use]
    pub fn new(board: &BoardLayout, groove_mm: f64) -> Self {
        let mut rings = closed(&board.edges);
        rings.extend(board.bores.iter().filter(|b| b.len() > 2).cloned());
        let mut out = Self {
            walls: Vec::new(),
            walls_near: Grid::default(),
            rings: Vec::new(),
            corners: Vec::new(),
            bends: Vec::new(),
            pieces: Vec::new(),
            near: Grid::default(),
            thickness: thickness(board),
            groove: groove_mm,
        };
        for ring in &rings {
            let (first, mut along) = (out.walls.len(), 0.0);
            for (k, &a) in ring.iter().enumerate() {
                let b = ring[(k + 1) % ring.len()];
                let long = distance(a, b);
                let dir = [(b[0] - a[0]) / long, (b[1] - a[1]) / long];
                out.walls_near.add(out.walls.len(), a, b, 0.0);
                out.walls.push(Wall {
                    a,
                    b,
                    dir,
                    inward: [-dir[1], dir[0]],
                    along,
                    of: out.rings.len(),
                });
                along += long;
            }
            out.rings.push(Ring {
                first,
                last: out.walls.len() - 1,
                long: along,
                is_convex: false,
            });
            out.corners.extend(ring);
        }
        out.face_inward();
        out.lay(board);
        for (k, &at) in out.corners.iter().enumerate() {
            for back in [false, true] {
                out.pieces.push(Piece {
                    a: at,
                    b: at,
                    radius: 0.0,
                    back,
                    of: Of::Corner(k),
                });
            }
        }
        for (k, p) in out.pieces.iter().enumerate() {
            out.near.add(k, p.a, p.b, p.radius);
        }
        out
    }

    /// The board has a closed outline.
    #[must_use]
    pub fn has_outline(&self) -> bool {
        !self.rings.is_empty()
    }

    /// Find the side of each wall that the board is on, and the corners that stick into it.
    fn face_inward(&mut self) {
        for k in 0..self.walls.len() {
            let w = self.walls[k];
            let middle = on(w.a, w.b, 0.5);
            let step = 1e-4;
            let beside = [
                middle[0] + w.inward[0] * step,
                middle[1] + w.inward[1] * step,
            ];
            if !self.is_on(beside) {
                self.walls[k].inward = [-w.inward[0], -w.inward[1]];
            }
        }
        for ring in &mut self.rings {
            for k in ring.first..=ring.last {
                let before = self.walls[if k == ring.first { ring.last } else { k - 1 }];
                // The next wall turns away from the board.
                self.bends
                    .push(dot(self.walls[k].dir, before.inward) < -1e-9);
            }
            ring.is_convex = self.bends[ring.first..=ring.last].iter().all(|b| *b);
        }
    }

    /// All copper on the two outer layers.
    fn lay(&mut self, board: &BoardLayout) {
        let last = board.layers.len().saturating_sub(1);
        let side = |layer: usize| match layer {
            0 => Some(false),
            l if l == last => Some(true),
            _ => None,
        };
        let mut add = |of: Of, back: bool, a: Point, b: Point, radius: f64| {
            self.pieces.push(Piece {
                a,
                b,
                radius,
                back,
                of,
            });
        };
        for t in &board.tracks {
            if let Some(back) = side(t.layer) {
                add(Of::Net(t.net), back, t.from, t.to, t.width / 2.0);
            }
        }
        for v in &board.vias {
            for back in [v.layers.0, v.layers.1].into_iter().filter_map(side) {
                add(Of::Net(v.net), back, v.at, v.at, v.size / 2.0);
            }
        }
        for (k, p) in board.pads.iter().enumerate() {
            let of = p.net.map_or(Of::Loose(k), Of::Net);
            for back in p.layers.iter().copied().filter_map(side) {
                for (line, radius) in p.lines() {
                    add(of, back, line[0], line[1], radius);
                }
            }
        }
        for f in &board.fills {
            let Some(back) = side(f.layer) else { continue };
            for (k, &a) in f.outline.iter().enumerate() {
                let b = f.outline[(k + 1) % f.outline.len()];
                add(Of::Net(f.net), back, a, b, 0.0);
            }
        }
    }

    /// The point is on the board, by what a line from it to the right crosses.
    fn is_on(&self, [x, y]: Point) -> bool {
        let mut inside = false;
        for w in &self.walls {
            let ([ax, ay], [bx, by]) = (w.a, w.b);
            if (ay > y) != (by > y) && x < (bx - ax) * (y - ay) / (by - ay) + ax {
                inside = !inside;
            }
        }
        inside
    }

    /// Whether a straight line stays on the board, and whether it crosses no gap at all. Gaps
    /// narrower than the groove do not stop it.
    fn stays(&self, p: Point, q: Point, near: &mut Vec<usize>) -> (bool, bool) {
        let length = distance(p, q);
        if !self.has_outline() || length < SAME_MM {
            return (true, true);
        }
        let d = sub(q, p);
        self.walls_near.near(p, q, 0.0, near);
        let is_beside = |w: &usize| {
            let w = &self.walls[*w];
            off_line(p, w.a, w.b).min(off_line(q, w.a, w.b)) < SAME_MM
        };
        let from_edge = near.iter().any(is_beside);
        let mut cuts = vec![0.0, 1.0];
        for w in near.iter().map(|&w| &self.walls[w]) {
            let e = sub(w.b, w.a);
            let turn = cross(d, e);
            if turn.abs() > 1e-12 {
                let k = cross(sub(w.a, p), e) / turn;
                let m = cross(sub(w.a, p), d) / turn;
                if k > 0.0 && k < 1.0 && (-1e-9..=1.0 + 1e-9).contains(&m) {
                    cuts.push(k);
                }
            } else {
                // Along each other.
                cuts.extend(
                    [w.a, w.b]
                        .map(|c| dot(sub(c, p), d) / (length * length))
                        .into_iter()
                        .filter(|k| *k > 0.0 && *k < 1.0),
                );
            }
        }
        if cuts.len() == 2 && !from_edge {
            return (true, true);
        }
        cuts.sort_by(f64::total_cmp);
        let mut whole = true;
        for pair in cuts.windows(2) {
            let gap = (pair[1] - pair[0]) * length;
            if gap < SAME_MM {
                continue;
            }
            let middle = on(p, q, (pair[0] + pair[1]) / 2.0);
            let on_line = |w: &usize| off_line(middle, self.walls[*w].a, self.walls[*w].b) < 1e-7;
            if self.is_on(middle) || near.iter().any(on_line) {
                continue;
            }
            whole = false;
            if gap >= self.groove {
                return (false, false);
            }
        }
        (true, whole)
    }

    /// The shortest ways between two groups of nets that are no longer than `reach`.
    #[must_use]
    pub fn between(&self, one: &HashSet<usize>, other: &HashSet<usize>, reach: f64) -> Apart {
        let in_group = |k: usize, group: &HashSet<usize>| match self.pieces[k].of {
            Of::Net(n) => group.contains(&n),
            _ => false,
        };
        let all = |group| (0..self.pieces.len()).filter(move |&k| in_group(k, group));
        // The search spreads from the smaller group.
        let (from, to): (Vec<usize>, _) = if all(one).count() <= all(other).count() {
            (all(one).collect(), other)
        } else {
            (all(other).collect(), one)
        };
        let is_target: Vec<bool> = (0..self.pieces.len()).map(|k| in_group(k, to)).collect();
        let left = self.left_to(&is_target);
        let mut out = Apart {
            creepage: None,
            clearance: None,
        };
        let mut bound = FIRST_MM.min(reach);
        loop {
            if out.clearance.is_none() {
                out.clearance = self.through_air(&from, &is_target, bound);
            }
            // What is found on one side leaves little to look for over the edges.
            let flat = self.search(&from, &is_target, &left, bound, false);
            let known = flat.as_ref().map_or(bound, |w| w.mm);
            out.creepage = self.search(&from, &is_target, &left, known, true).or(flat);
            if out.creepage.is_some() || bound >= reach {
                break;
            }
            bound = (bound * 2.0).min(reach);
        }
        // Around an edge the way through the air follows the board.
        if let Some(c) = &out.creepage {
            if out.clearance.as_ref().map_or(true, |a| a.mm > c.mm) {
                out.clearance.clone_from(&out.creepage);
            }
        }
        out
    }

    /// From each piece to a box around everything that is looked for.
    fn left_to(&self, is_target: &[bool]) -> Vec<f64> {
        let mut around = [[f64::INFINITY; 2], [f64::NEG_INFINITY; 2]];
        for (p, _) in self.pieces.iter().zip(is_target).filter(|p| *p.1) {
            for k in 0..2 {
                around[0][k] = around[0][k].min(p.a[k].min(p.b[k]) - p.radius);
                around[1][k] = around[1][k].max(p.a[k].max(p.b[k]) + p.radius);
            }
        }
        self.pieces
            .iter()
            .map(|p| {
                let off = [0, 1].map(|k| {
                    let below = around[0][k] - p.a[k].max(p.b[k]) - p.radius;
                    let above = p.a[k].min(p.b[k]) - p.radius - around[1][k];
                    below.max(above).max(0.0)
                });
                off[0].hypot(off[1])
            })
            .collect()
    }

    fn net(&self, k: usize) -> usize {
        match self.pieces[k].of {
            Of::Net(n) => n,
            _ => usize::MAX,
        }
    }

    fn through_air(&self, from: &[usize], is_target: &[bool], bound: f64) -> Option<Way> {
        let (mut near, mut walls) = (Vec::new(), Vec::new());
        let mut best: Option<Way> = None;
        for &i in from {
            let a = &self.pieces[i];
            let most = best.as_ref().map_or(bound, |b| b.mm);
            self.near.near(a.a, a.b, a.radius + most, &mut near);
            for &j in near.iter().filter(|&&j| is_target[j]) {
                let b = &self.pieces[j];
                let most = best.as_ref().map_or(bound + SAME_MM, |b| b.mm);
                let (p, q, flat) = rims(a, b);
                let mm = if a.back == b.back {
                    flat
                } else {
                    flat.hypot(self.thickness)
                };
                if mm >= most {
                    continue;
                }
                // To the other side only through a cut-out. The board is in the way at both ends, so
                // the straight line is less than the real way, and never more.
                if a.back != b.back && self.stays_exactly(p, q, &mut walls) {
                    continue;
                }
                best = Some(Way {
                    mm,
                    points: vec![
                        On {
                            at: p,
                            back: a.back,
                        },
                        On {
                            at: q,
                            back: b.back,
                        },
                    ],
                    nets: [self.net(i), self.net(j)],
                });
            }
        }
        best
    }

    fn stays_exactly(&self, p: Point, q: Point, near: &mut Vec<usize>) -> bool {
        self.stays(p, q, near).1
    }

    /// The way over the surface, if there is one within `bound`.
    fn search(
        &self,
        from: &[usize],
        is_target: &[bool],
        left: &[f64],
        bound: f64,
        over_edges: bool,
    ) -> Option<Way> {
        let mut s = Search {
            mm: vec![f64::INFINITY; self.pieces.len()],
            from: vec![None; self.pieces.len()],
            open: BinaryHeap::new(),
            bound: bound + SAME_MM,
            best: None,
            left: left.to_vec(),
        };
        for &k in from {
            s.mm[k] = 0.0;
            s.open.push(Next(0.0, k));
        }
        let mut room = [Vec::new(), Vec::new(), Vec::new()];
        while let Some(Next(mm, k)) = s.open.pop() {
            if mm > s.mm[k] || is_target[k] || mm + s.left[k] > s.bound {
                continue;
            }
            if mm >= s.bound {
                break;
            }
            self.spread(k, &mut s, is_target, &mut room);
            if over_edges {
                self.over_the_edge(k, &mut s, is_target, &mut room);
            }
        }
        let end = s.best?;
        let (mut points, mut at) = (Vec::new(), end);
        while let Some((before, places)) = &s.from[at] {
            points.extend(places.iter().rev());
            at = *before;
        }
        points.reverse();
        points.dedup();
        Some(Way {
            mm: s.mm[end],
            points,
            nets: [self.net(at), self.net(end)],
        })
    }

    /// Straight over the same side.
    fn spread(&self, k: usize, s: &mut Search, is_target: &[bool], room: &mut [Vec<usize>; 3]) {
        let [near, walls, _] = room;
        let (a, mm) = (&self.pieces[k], s.mm[k]);
        let place = |at| On { at, back: a.back };
        match a.of {
            Of::Corner(_) => {
                // Both sides of a corner follow each other in the list.
                let twin = if a.back { k - 1 } else { k + 1 };
                let down = On {
                    at: a.a,
                    back: !a.back,
                };
                s.offer(
                    twin,
                    mm + self.thickness,
                    (k, vec![place(a.a), down]),
                    false,
                );
            }
            Of::Loose(pad) => {
                // The rest of the same copper is reached for nothing.
                for back in [k.wrapping_sub(1), k + 1] {
                    if self
                        .pieces
                        .get(back)
                        .is_some_and(|p| p.of == Of::Loose(pad))
                    {
                        let to = On {
                            at: self.pieces[back].a,
                            back: self.pieces[back].back,
                        };
                        s.offer(back, mm, (k, vec![place(a.a), to]), false);
                    }
                }
            }
            Of::Net(_) => {}
        }
        self.near.near(a.a, a.b, a.radius + s.bound - mm, near);
        // The closest first: each that is found may leave out many others.
        let mut list: Vec<(f64, usize, Point, Point)> = near
            .iter()
            .filter(|&&j| {
                let b = &self.pieces[j];
                b.back == a.back && (is_target[j] || !matches!(b.of, Of::Net(_)))
            })
            .map(|&j| {
                let (p, q, d) = rims(a, &self.pieces[j]);
                (mm + d, j, p, q)
            })
            .filter(|c| s.helps(c.1, c.0))
            .collect();
        list.sort_by(|x, y| x.0.total_cmp(&y.0));
        for (d, j, p, q) in list {
            if s.helps(j, d) && self.stays(p, q, walls).0 {
                s.offer(j, d, (k, vec![place(p), place(q)]), is_target[j]);
            }
        }
    }

    /// The walls that a way from or to something can cross first, with their distance from it.
    fn walls_at(&self, piece: &Piece, reach: f64, out: &mut Vec<(usize, f64)>) {
        let mut near = Vec::new();
        self.walls_near
            .near(piece.a, piece.b, piece.radius + reach, &mut near);
        let own = match piece.of {
            Of::Corner(c) => Some((c, self.rings[self.walls[c].of], self.walls[c].of)),
            _ => None,
        };
        out.clear();
        out.extend(near.into_iter().filter_map(|k| {
            let w = &self.walls[k];
            // Corners are numbered like the walls that begin at them.
            if let Some((c, ring, of)) = own {
                let before = if c == ring.first { ring.last } else { c - 1 };
                if ring.is_convex && w.of == of && k != c && k != before {
                    return None;
                }
            }
            let (p, q) = closest(piece.a, piece.b, w.a, w.b);
            let mm = (distance(p, q) - piece.radius).max(0.0);
            (mm <= reach).then_some((k, mm))
        }));
    }

    /// Over an edge to the other side, with the side of the board unrolled.
    fn over_the_edge(
        &self,
        k: usize,
        s: &mut Search,
        is_target: &[bool],
        room: &mut [Vec<usize>; 3],
    ) {
        let [near, crossed, _] = room;
        let (a, mm) = (self.pieces[k], s.mm[k]);
        let left = s.bound - mm - self.thickness;
        if left <= 0.0 || matches!(a.of, Of::Corner(c) if !self.bends[c]) {
            return;
        }
        let (mut leave, mut land) = (Vec::new(), Vec::new());
        self.walls_at(&a, left, &mut leave);
        if leave.is_empty() {
            return;
        }
        self.near.near(a.a, a.b, a.radius + left, near);
        for &j in near.iter() {
            let b = self.pieces[j];
            let counts = match b.of {
                Of::Net(_) => is_target[j],
                Of::Loose(_) => true,
                Of::Corner(c) => self.bends[c],
            };
            if b.back == a.back || !counts {
                continue;
            }
            self.walls_at(&b, left, &mut land);
            for (&(first, to_first), &(second, to_second)) in
                leave.iter().flat_map(|w| land.iter().map(move |v| (w, v)))
            {
                let (w, v) = (self.walls[first], self.walls[second]);
                if w.of != v.of {
                    continue;
                }
                let ring = self.rings[w.of].long;
                let ahead = (v.along - w.along).rem_euclid(ring);
                for shift in [ahead, ahead - ring] {
                    // What lies between both walls, along the outline.
                    let apart = (shift - distance(w.a, w.b))
                        .max(-shift - distance(v.a, v.b))
                        .max(0.0);
                    let least = (to_first + self.thickness + to_second).hypot(apart);
                    if !s.helps(j, mm + least) {
                        continue;
                    }
                    let Some((d, [p, q])) = self.unrolled(&a, &w, &b, &v, shift) else {
                        continue;
                    };
                    if !s.helps(j, mm + d)
                        || !self.stays(p[0], p[1], crossed).0
                        || !self.stays(q[0], q[1], crossed).0
                    {
                        continue;
                    }
                    let mut over = p.map(|at| On { at, back: a.back }).to_vec();
                    over.extend(q.map(|at| On { at, back: b.back }));
                    s.offer(j, mm + d, (k, over), is_target[j]);
                }
            }
        }
    }

    /// Length of the way from copper on one side over wall `w`, along the side of the board and over
    /// wall `v` to copper on the other. With the straight stretch on each side.
    #[allow(clippy::many_single_char_names)]
    fn unrolled(
        &self,
        a: &Piece,
        w: &Wall,
        b: &Piece,
        v: &Wall,
        shift: f64,
    ) -> Option<(f64, [[Point; 2]; 2])> {
        // Along the wall, and away from it onto the board.
        let place = |wall: &Wall, p: Point| {
            let off = sub(p, wall.a);
            [dot(off, wall.dir), dot(off, wall.inward)]
        };
        let one = |p: Point| {
            let [u, away] = place(w, p);
            [u, -away]
        };
        let two = |p: Point| {
            let [u, away] = place(v, p);
            [u + shift, self.thickness + away]
        };
        let flat = |p: &Piece, to: &dyn Fn(Point) -> Point| Piece {
            a: to(p.a),
            b: to(p.b),
            ..*p
        };
        let (p, q, d) = rims(&flat(a, &one), &flat(b, &two));
        if p[1] > 0.0 || q[1] < self.thickness {
            return None;
        }
        let back = |wall: &Wall, [u, away]: Point| {
            [0, 1].map(|k| wall.a[k] + wall.dir[k] * u + wall.inward[k] * away)
        };
        // Where the straight line passes a height, if that is on the wall.
        let crosses = |wall: &Wall, height: f64, shift: f64| {
            let u = p[0] + (q[0] - p[0]) * (height - p[1]) / (q[1] - p[1]) - shift;
            let long = distance(wall.a, wall.b);
            (-SAME_MM..=long + SAME_MM)
                .contains(&u)
                .then(|| back(wall, [u, 0.0]))
        };
        let leaves = crosses(w, 0.0, 0.0)?;
        let lands = crosses(v, self.thickness, shift)?;
        let start = back(w, [p[0], -p[1]]);
        let end = back(v, [q[0] - shift, q[1] - self.thickness]);
        Some((d, [[start, leaves], [lands, end]]))
    }
}
