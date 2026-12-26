//! Direct current through the copper of a board, one net at a time.
//!
//! A track is a chain of resistors. The filled zones are a mesh that is fine where current enters
//! or an edge is near, and coarse in open copper. Pads and what is soldered to them count as one
//! potential. The idea of solving the voltage drop on the filled zones saved in a KiCad board
//! follows KiPI (<https://github.com/drewsum/KiPI>); none of its code is used.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use probio_kicad::layout::read_layout;

/// What a study answers when it was told to stop.
pub const STOPPED: &str = "Stopped";

mod cavities;
mod channel;
pub mod classes;
pub mod cooling;
pub mod coupled;
pub mod crosstalk;
pub mod distances;
pub mod emission;
mod far_end;
mod grid;
pub mod heat;
mod holes;
pub mod impedance;
pub mod insulation;
pub mod memory;
pub mod pairs;
pub mod patch;
mod planes;
pub mod review;
pub mod room;
pub mod route;
pub mod signal_path;
pub mod supply;
mod swing;
pub mod switching;
pub mod trial;
pub mod view;
pub mod waveform;
pub mod window;
pub mod wiring;

use probio_kicad::layout::{distance, BoardLayout, Pad, Point, Track};

use grid::Sheet;
use probio_field::network::Network;

/// A board and the nets of it that were needed so far.
#[derive(Debug, Default)]
pub struct BoardCopper {
    pub layout: BoardLayout,
    /// Where it was read from, with the hash of what was there.
    pub file: Option<(std::path::PathBuf, u64)>,
    /// Least distance between copper of different nets, from the project's settings.
    pub clearance_mm: f64,
    /// Width that a cut-out needs to count for creepage, if the project says.
    pub groove_mm: Option<f64>,
    /// By net: the impedance its net class asks for.
    pub asked: HashMap<usize, classes::Asked>,
    nets: Mutex<HashMap<usize, Arc<Option<NetCopper>>>>,
    /// Changes of layers that were solved in 3D.
    windows: Mutex<HashMap<window::Key, window::Found>>,
}

impl BoardCopper {
    #[must_use]
    pub fn new(layout: BoardLayout) -> Self {
        Self {
            layout,
            file: None,
            clearance_mm: room::USUAL_CLEARANCE_MM,
            groove_mm: None,
            asked: HashMap::new(),
            nets: Mutex::default(),
            windows: Mutex::default(),
        }
    }

    /// The same board with some tracks made another width, by index.
    #[must_use]
    pub fn with_widths(&self, widths: &[(usize, f64)]) -> Self {
        let mut layout = self.layout.clone();
        let mut nets = self
            .nets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for &(track, width) in widths {
            if let Some(t) = layout.tracks.get_mut(track) {
                t.width = width;
                nets.remove(&t.net);
            }
        }
        Self {
            layout,
            file: self.file.clone(),
            clearance_mm: self.clearance_mm,
            groove_mm: self.groove_mm,
            asked: self.asked.clone(),
            nets: Mutex::new(nets),
            windows: Mutex::default(),
        }
    }

    /// The same project with another layout, of which nothing is solved yet.
    #[must_use]
    pub fn with_layout(&self, layout: BoardLayout) -> Self {
        Self {
            file: self.file.clone(),
            clearance_mm: self.clearance_mm,
            groove_mm: self.groove_mm,
            asked: self.asked.clone(),
            ..Self::new(layout)
        }
    }

    /// The board KiCad keeps next to a schematic, if it is there.
    #[must_use]
    pub fn file_beside(schematic: &Path) -> Option<std::path::PathBuf> {
        Some(schematic.with_extension("kicad_pcb")).filter(|p| p.is_file())
    }

    /// Read a `.kicad_pcb`.
    pub fn open(path: &Path) -> Result<Self, String> {
        let source = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        Self::from_text(path, &source)
    }

    /// Read a board from its text, which may have changes that are not in its file yet.
    pub fn from_text(path: &Path, source: &str) -> Result<Self, String> {
        let mut board = read_layout(source)
            .map(Self::new)
            .map_err(|e| e.to_string())?;
        board.file = Some((
            path.to_path_buf(),
            probio_kicad::content_hash_fnv64(source.as_bytes()),
        ));
        board.clearance_mm = room::clearance_beside(path);
        board.groove_mm = room::groove_beside(path);
        board.asked = classes::asked_beside(path, &board.layout.nets);
        Ok(board)
    }

    /// Prepare the nets with zones, which take longest, so that the first run doesn't wait for them.
    pub fn warm_up(&self) {
        let mut nets: Vec<usize> = self.layout.fills.iter().map(|f| f.net).collect();
        nets.sort_unstable();
        nets.dedup();
        for net in nets {
            let _ = self.net(net);
        }
    }

    /// The copper of a net, worked out the first time and kept.
    #[must_use]
    pub fn net(&self, net: usize) -> Arc<Option<NetCopper>> {
        let kept = |nets: &HashMap<usize, Arc<Option<NetCopper>>>| nets.get(&net).cloned();
        let lock = || self.nets.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(found) = kept(&lock()) {
            return found;
        }
        let built = Arc::new(NetCopper::build(&self.layout, net));
        lock().entry(net).or_insert(built).clone()
    }
}

/// Copper at 25 °C, in ohm-millimetres. Plated copper is a little worse than the textbook figure.
const RHO_MM: f64 = 1.75e-5;
/// Copper on the wall of a plated hole.
const PLATING_MM: f64 = 0.025;
/// Tracks are cut into pieces no longer than this, so what they cross can join them.
const PIECE_MM: f64 = 0.25;

/// Copper closer than this counts as touching: no factory etches such a gap.
const GAP_MM: f64 = 0.02;

/// Part of the network that has a width to judge a current by.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Piece {
    Track(usize),
    Via(usize),
}

/// The copper of one net as resistors between nodes.
#[derive(Debug)]
pub struct NetCopper {
    network: Network,
    /// Index into the board's pads, and the node the pad is.
    pads: Vec<(usize, usize)>,
    pieces: Vec<(Piece, usize, usize, f64)>,
    /// Squares the zones were cut into.
    cells: Vec<Cell>,
    /// Pairs of nodes next to each other in a zone, and the conductance between them.
    links: Vec<(usize, usize, f64)>,
}

/// A square of a filled zone.
#[derive(Debug, Clone, Copy)]
struct Cell {
    layer: usize,
    at: Point,
    width: f64,
    node: usize,
}

/// What flows, and the voltages it causes.
#[derive(Debug)]
pub struct NetDrop {
    /// Index into the board's pads, with the voltage there relative to the reference pad. None for
    /// pads that no copper joins to it.
    pub pads: Vec<(usize, Option<f64>)>,
    pub tracks: Vec<Flow>,
    pub vias: Vec<Flow>,
    /// At every node, relative to the reference pad.
    volts: Vec<Option<f64>>,
}

/// Current in a track or via, where it carries most.
#[derive(Debug, Clone, Copy)]
pub struct Flow {
    /// Into the board's tracks or vias.
    pub index: usize,
    /// Average, positive from a track's start to its end.
    pub amps: f64,
    /// With the ripple, which is what warms it.
    pub rms: f64,
}

/// Nodes that turn out to be the same piece of metal.
#[derive(Default)]
struct Joined {
    same: Vec<usize>,
    at: Vec<Point>,
}

impl Joined {
    fn add(&mut self, at: Point) -> usize {
        self.at.push(at);
        self.same.push(self.same.len());
        self.same.len() - 1
    }

    fn root(&mut self, mut n: usize) -> usize {
        while self.same[n] != n {
            self.same[n] = self.same[self.same[n]];
            n = self.same[n];
        }
        n
    }

    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.root(a), self.root(b));
        self.same[a.max(b)] = a.min(b);
    }
}

/// Nearest points of two tracks: how far along each, and the distance between them.
fn nearest(a: &Track, b: &Track) -> (f64, f64, f64) {
    let along = |t: &Track, k: f64| {
        [
            t.from[0] + (t.to[0] - t.from[0]) * k,
            t.from[1] + (t.to[1] - t.from[1]) * k,
        ]
    };
    let onto = |t: &Track, p: Point| {
        let d = [t.to[0] - t.from[0], t.to[1] - t.from[1]];
        let len2 = d[0] * d[0] + d[1] * d[1];
        if len2 < 1e-18 {
            return 0.0;
        }
        (((p[0] - t.from[0]) * d[0] + (p[1] - t.from[1]) * d[1]) / len2).clamp(0.0, 1.0)
    };
    let mut best = (0.0, 0.0, f64::INFINITY);
    let mut offer = |s: f64, t: f64| {
        let d = distance(along(a, s), along(b, t));
        if d < best.2 - 1e-9 {
            best = (s, t, d);
        }
    };
    offer(0.0, onto(b, a.from));
    offer(1.0, onto(b, a.to));
    offer(onto(a, b.from), 0.0);
    offer(onto(a, b.to), 1.0);
    let (u, v) = (
        [a.to[0] - a.from[0], a.to[1] - a.from[1]],
        [b.to[0] - b.from[0], b.to[1] - b.from[1]],
    );
    let cross = u[0] * v[1] - u[1] * v[0];
    if cross.abs() > 1e-12 {
        let w = [b.from[0] - a.from[0], b.from[1] - a.from[1]];
        let s = (w[0] * v[1] - w[1] * v[0]) / cross;
        let t = (w[0] * u[1] - w[1] * u[0]) / cross;
        if (0.0..=1.0).contains(&s) && (0.0..=1.0).contains(&t) {
            offer(s, t);
        }
    }
    best
}

/// Where a track is cut, and the node at each cut.
struct Cuts {
    track: usize,
    at: Vec<(f64, usize)>,
}

impl Cuts {
    fn point(track: &Track, k: f64) -> Point {
        [
            track.from[0] + (track.to[0] - track.from[0]) * k,
            track.from[1] + (track.to[1] - track.from[1]) * k,
        ]
    }

    /// The node at this place along the track, made if there is none.
    fn node(&mut self, k: f64, track: &Track, nodes: &mut Joined) -> usize {
        let length = distance(track.from, track.to);
        if let Some(&(_, n)) = self
            .at
            .iter()
            .find(|(at, _)| (at - k).abs() * length < 1e-3)
        {
            return n;
        }
        let n = nodes.add(Self::point(track, k));
        self.at.push((k, n));
        n
    }
}

impl NetCopper {
    /// None if the net has no pads on the board.
    #[must_use]
    pub fn build(board: &BoardLayout, net: usize) -> Option<Self> {
        let mut nodes = Joined::default();
        let pads: Vec<(usize, usize)> = board
            .pads
            .iter()
            .enumerate()
            .filter(|(_, p)| p.net == Some(net))
            .map(|(i, p)| (i, nodes.add(p.at)))
            .collect();
        if pads.is_empty() {
            return None;
        }
        // One node per copper layer a via reaches.
        let vias: Vec<(usize, Vec<usize>)> = board
            .vias
            .iter()
            .enumerate()
            .filter(|(_, v)| v.net == net)
            .map(|(i, v)| {
                (
                    i,
                    (v.layers.0..=v.layers.1).map(|_| nodes.add(v.at)).collect(),
                )
            })
            .collect();
        let sheets: Vec<Sheet> = (0..board.layers.len())
            .filter_map(|layer| Sheet::draw(board, net, layer))
            .collect();
        let sheet_on = |layer: usize| sheets.iter().find(|s| s.layer == layer);

        let mut cuts: Vec<Cuts> = board
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.net == net && distance(t.from, t.to) > 1e-6)
            .map(|(i, t)| {
                let length = distance(t.from, t.to);
                let mut c = Cuts {
                    track: i,
                    at: Vec::new(),
                };
                let count = (1..10_000)
                    .find(|&n| length / f64::from(n) <= PIECE_MM)
                    .unwrap_or(10_000);
                for k in 0..=count {
                    let k = f64::from(k) / f64::from(count);
                    c.at.push((k, nodes.add(Cuts::point(t, k))));
                }
                c
            })
            .collect();

        // Tracks that meet: exactly, or (looked at last) only by their width.
        let mut touching = Vec::new();
        for i in 0..cuts.len() {
            for j in i + 1..cuts.len() {
                let (a, b) = (&board.tracks[cuts[i].track], &board.tracks[cuts[j].track]);
                let reach = (a.width + b.width) / 2.0;
                let apart = |k: usize| {
                    a.from[k].min(a.to[k]) > b.from[k].max(b.to[k]) + reach
                        || b.from[k].min(b.to[k]) > a.from[k].max(a.to[k]) + reach
                };
                if a.layer != b.layer || apart(0) || apart(1) {
                    continue;
                }
                let (s, t, d) = nearest(a, b);
                if d < 1e-3 {
                    let (n, m) = (
                        cuts[i].node(s, a, &mut nodes),
                        cuts[j].node(t, b, &mut nodes),
                    );
                    nodes.join(n, m);
                } else if d < reach {
                    touching.push((i, s, j, t));
                }
            }
        }
        for (v, layers) in &vias {
            let via = &board.vias[*v];
            for c in &mut cuts {
                let track = &board.tracks[c.track];
                if !(via.layers.0..=via.layers.1).contains(&track.layer) {
                    continue;
                }
                let spot = Track {
                    from: via.at,
                    to: via.at,
                    ..track.clone()
                };
                let (k, _, d) = nearest(track, &spot);
                if d < via.size / 2.0 {
                    let n = c.node(k, track, &mut nodes);
                    nodes.join(n, layers[track.layer - via.layers.0]);
                }
            }
            for &(p, node) in &pads {
                let pad = &board.pads[p];
                if pad.contains(via.at, 0.0) {
                    for &layer in &pad.layers {
                        if (via.layers.0..=via.layers.1).contains(&layer) {
                            nodes.join(node, layers[layer - via.layers.0]);
                        }
                    }
                }
            }
        }
        for &(p, node) in &pads {
            let pad = &board.pads[p];
            for c in &cuts {
                let track = &board.tracks[c.track];
                if !pad.layers.contains(&track.layer) {
                    continue;
                }
                for &(k, n) in &c.at {
                    if pad.contains(Cuts::point(track, k), 0.0) {
                        nodes.join(node, n);
                    }
                }
            }
        }

        // Places where something else reaches into a zone.
        let mut edges: Vec<(usize, usize, f64)> = Vec::new();
        let mut cells: Vec<Cell> = Vec::new();
        for sheet in &sheets {
            let mut contacts: Vec<(usize, Vec<usize>)> = Vec::new();
            for &(p, node) in &pads {
                let pad: &Pad = &board.pads[p];
                if pad.layers.contains(&sheet.layer) {
                    contacts.push((
                        node,
                        sheet.cells(pad.at, pad.reach(), |q| pad.contains(q, 0.0)),
                    ));
                }
            }
            for (v, layers) in &vias {
                let via = &board.vias[*v];
                if (via.layers.0..=via.layers.1).contains(&sheet.layer) {
                    contacts.push((
                        layers[sheet.layer - via.layers.0],
                        sheet.disc(via.at, via.size / 2.0),
                    ));
                }
            }
            for c in &cuts {
                let track = &board.tracks[c.track];
                if track.layer != sheet.layer {
                    continue;
                }
                let inside: Vec<Option<u32>> =
                    c.at.iter()
                        .map(|&(k, _)| sheet.island(Cuts::point(track, k)))
                        .collect();
                let mut order: Vec<usize> = (0..c.at.len()).collect();
                order.sort_by(|&a, &b| c.at[a].0.total_cmp(&c.at[b].0));
                for (place, &i) in order.iter().enumerate() {
                    let edge = [place.checked_sub(1), Some(place + 1)]
                        .into_iter()
                        .flatten()
                        .any(|q| order.get(q).is_some_and(|&q| inside[q] != inside[i]));
                    // Deep inside, the zone carries the current. Joining there would short it.
                    if inside[i].is_some() && edge {
                        let (k, n) = c.at[i];
                        contacts.push((n, sheet.disc(Cuts::point(track, k), track.width / 2.0)));
                    }
                }
            }
            let mesh = sheet.mesh(&contacts);
            let first = nodes.same.len();
            for (&at, &width) in mesh.cells.iter().zip(&mesh.widths) {
                cells.push(Cell {
                    layer: sheet.layer,
                    at,
                    width,
                    node: nodes.add(at),
                });
            }
            for (node, cells) in &mesh.contacts {
                for cell in cells {
                    nodes.join(*node, first + cell);
                }
            }
            let square = RHO_MM / board.layers[sheet.layer].thickness_mm;
            edges.extend(
                mesh.edges
                    .iter()
                    .map(|&(a, b, squares)| (first + a, first + b, squares / square)),
            );
        }

        let mut pieces = Vec::new();
        for c in &mut cuts {
            let track = &board.tracks[c.track];
            c.at.sort_by(|a, b| a.0.total_cmp(&b.0));
            let area = track.width * board.layers[track.layer].thickness_mm;
            let length = distance(track.from, track.to);
            for pair in c.at.windows(2) {
                let ((k0, a), (k1, b)) = (pair[0], pair[1]);
                // Inside a zone, a track is part of its copper already.
                let in_zone = sheet_on(track.layer).is_some_and(|s| {
                    let from = s.island(Cuts::point(track, k0));
                    from.is_some() && from == s.island(Cuts::point(track, k1))
                });
                if !in_zone {
                    let siemens = area / (RHO_MM * ((k1 - k0) * length).max(1e-4));
                    pieces.push((Piece::Track(c.track), a, b, siemens));
                }
            }
        }
        for (v, layers) in &vias {
            let via = &board.vias[*v];
            let wall = std::f64::consts::PI * (via.drill + PLATING_MM) * PLATING_MM;
            for (k, pair) in layers.windows(2).enumerate() {
                let (a, b) = (via.layers.0 + k, via.layers.0 + k + 1);
                let length = (board.layers[b].depth_mm - board.layers[a].depth_mm).max(1e-3);
                pieces.push((Piece::Via(*v), pair[0], pair[1], wall / (RHO_MM * length)));
            }
        }

        // Copper that overlaps without its centre lines meeting. Only where nothing else joins the
        // two, or every bend would be bypassed by the pieces either side of it.
        let mut island = Joined {
            same: (0..nodes.same.len()).collect(),
            at: Vec::new(),
        };
        for i in 0..nodes.same.len() {
            let r = nodes.root(i);
            island.join(i, r);
        }
        for &(a, b, _) in edges.iter().chain(
            pieces
                .iter()
                .map(|(_, a, b, g)| (*a, *b, *g))
                .collect::<Vec<_>>()
                .iter(),
        ) {
            island.join(a, b);
        }
        let mut link = |nodes: &mut Joined, a: usize, b: usize| {
            if island.root(a) != island.root(b) {
                island.join(a, b);
                nodes.join(a, b);
            }
        };
        let node_near = |c: &Cuts, k: f64| {
            c.at.iter()
                .min_by(|a, b| (a.0 - k).abs().total_cmp(&(b.0 - k).abs()))
                .map(|&(_, n)| n)
        };
        for (i, s, j, t) in touching {
            if let (Some(a), Some(b)) = (node_near(&cuts[i], s), node_near(&cuts[j], t)) {
                link(&mut nodes, a, b);
            }
        }
        for &(p, node) in &pads {
            let pad = &board.pads[p];
            for c in &cuts {
                let track = &board.tracks[c.track];
                if !pad.layers.contains(&track.layer) {
                    continue;
                }
                let touch =
                    c.at.iter()
                        .find(|(k, _)| pad.contains(Cuts::point(track, *k), track.width / 2.0));
                if let Some(&(_, n)) = touch {
                    link(&mut nodes, node, n);
                }
            }
            for (v, layers) in &vias {
                let via = &board.vias[*v];
                if pad.contains(via.at, via.size / 2.0) {
                    for &layer in &pad.layers {
                        if (via.layers.0..=via.layers.1).contains(&layer) {
                            link(&mut nodes, node, layers[layer - via.layers.0]);
                        }
                    }
                }
            }
            for &(q, other) in &pads {
                let second = &board.pads[q];
                if q > p
                    && second.layers.iter().any(|l| pad.layers.contains(l))
                    && (pad.rim().iter().any(|&r| second.contains(r, GAP_MM))
                        || second.rim().iter().any(|&r| pad.contains(r, GAP_MM)))
                {
                    link(&mut nodes, node, other);
                }
            }
        }

        // Number what is left after joining.
        let mut number = vec![usize::MAX; nodes.same.len()];
        let mut places: Vec<Point> = Vec::new();
        let mut id = |nodes: &mut Joined, n: usize| {
            let r = nodes.root(n);
            if number[r] == usize::MAX {
                number[r] = places.len();
                places.push(nodes.at[r]);
            }
            number[r]
        };
        let mut all = Vec::with_capacity(edges.len() + pieces.len());
        let links: Vec<(usize, usize, f64)> = edges
            .into_iter()
            .map(|(a, b, g)| (id(&mut nodes, a), id(&mut nodes, b), g))
            .collect();
        all.extend_from_slice(&links);
        for cell in &mut cells {
            cell.node = id(&mut nodes, cell.node);
        }
        for (_, a, b, g) in &mut pieces {
            *a = id(&mut nodes, *a);
            *b = id(&mut nodes, *b);
            all.push((*a, *b, *g));
        }
        let pads: Vec<(usize, usize)> = pads
            .into_iter()
            .map(|(p, n)| (p, id(&mut nodes, n)))
            .collect();
        Some(Self {
            network: Network::new(&places, &all),
            pads,
            pieces,
            cells,
            links,
        })
    }

    #[must_use]
    pub fn size(&self) -> usize {
        self.network.size()
    }

    /// Solve for currents entering the net at pads (amps, by index into the board's pads; what
    /// leaves is negative). The reference pad takes up whatever they don't add up to.
    #[must_use]
    pub fn solve(&self, currents: &[(usize, f64)], reference: usize) -> Option<NetDrop> {
        self.solve_with_ripple(currents, &[], reference)
    }

    /// Like [`Self::solve`] for the average currents, with patterns of ripple around them that are
    /// independent of each other, so that their heat adds up.
    #[must_use]
    pub fn solve_with_ripple(
        &self,
        currents: &[(usize, f64)],
        ripple: &[Vec<(usize, f64)>],
        reference: usize,
    ) -> Option<NetDrop> {
        let node_of = |pad: usize| self.pads.iter().find(|(p, _)| *p == pad).map(|(_, n)| *n);
        let ground = node_of(reference)?;
        let solve = |currents: &[(usize, f64)]| {
            let mut inject = vec![0.0; self.network.size()];
            for &(pad, amps) in currents {
                if let Some(n) = node_of(pad) {
                    inject[n] += amps;
                }
            }
            self.network.solve(&inject, ground)
        };
        let through = |volts: &[Option<f64>], &(_, a, b, siemens): &(Piece, usize, usize, f64)| {
            Some((volts[a]? - volts[b]?) * siemens)
        };
        let volts = solve(currents);
        let ripple: Vec<_> = ripple.iter().map(|r| solve(r)).collect();
        let mut tracks: Vec<Flow> = Vec::new();
        let mut vias: Vec<Flow> = Vec::new();
        for piece in &self.pieces {
            let Some(amps) = through(&volts, piece) else {
                continue;
            };
            let squares: f64 = ripple
                .iter()
                .filter_map(|v| through(v, piece))
                .map(|a| a * a)
                .sum();
            let rms = (amps * amps + squares).sqrt();
            let (list, index) = match piece.0 {
                Piece::Track(i) => (&mut tracks, i),
                Piece::Via(i) => (&mut vias, i),
            };
            match list.last_mut() {
                Some(last) if last.index == index => {
                    if amps.abs() > last.amps.abs() {
                        last.amps = amps;
                    }
                    last.rms = last.rms.max(rms);
                }
                _ => list.push(Flow { index, amps, rms }),
            }
        }
        Some(NetDrop {
            pads: self.pads.iter().map(|&(p, n)| (p, volts[n])).collect(),
            tracks,
            vias,
            volts,
        })
    }
}

/// Resistance of a track from end to end.
#[must_use]
pub fn track_ohms(board: &BoardLayout, t: &Track) -> f64 {
    RHO_MM * distance(t.from, t.to) / (t.width * board.layers[t.layer].thickness_mm)
}

/// How much a long track alone on a board warms up, in still air. Fitted to the measurements of
/// IPC-2152 by Brooks and Adam, “Trace Currents and Temperatures Revisited”, 2015. Tracks on inner
/// layers are no warmer, and copper around any track makes it cooler.
#[must_use]
pub fn warming_c(amps: f64, width_mm: f64, thickness_mm: f64) -> f64 {
    const MILS: f64 = 1.0 / 0.0254;
    215.3 * amps * amps / ((width_mm * MILS).powf(1.15) * thickness_mm * MILS)
}

/// [`warming_c`] for a via, as if its wall was unrolled.
#[must_use]
pub fn via_warming_c(amps: f64, drill: f64) -> f64 {
    warming_c(
        amps,
        std::f64::consts::PI * (drill + PLATING_MM),
        PLATING_MM,
    )
}
