//! Two tracks from end to end over frequency: where they couple, what is in their way, what hangs
//! on them. An edge at their start gives the waves at their ends.

use std::sync::Arc;

use probio_field::measured::Measured;
use probio_field::ports::{Circuit, Edge};
use probio_field::vias::Via;
use probio_field::waves::{Foil, Laminate, Waves};
use probio_field::Complex64;
use probio_kicad::layout::{BoardLayout, Point};

use super::coupled::Ends;
use super::crosstalk::{join, Joined, LOOSE};
use super::impedance::{Shape, Slicer};
use super::route::{Branch, Root};
use super::window::Passage;
use crate::ibis::Lead;

/// One of the two: its nets on the board, track and place of each cell, resistors after some of the
/// cells, vias before some, and what hangs on it at which cell.
pub(super) struct Lane {
    pub cells: Vec<(usize, Point)>,
    pub nets: Vec<usize>,
    pub series: Vec<(usize, f64)>,
    /// Vias, each before the cell with this number.
    pub vias: Vec<(usize, Through)>,
    /// Branches of each leg, with the cell that the leg starts at.
    pub branches: Vec<(usize, Vec<Branch>)>,
    /// Places that something is connected to, by leg.
    pub taps: Vec<(usize, Root)>,
}

/// A change of layers: a via between round openings, or a window of the board with one or both lanes in it.
#[derive(Clone)]
pub(super) enum Through {
    Via(Arc<Via>),
    Window(Arc<Passage>),
}

impl Lane {
    /// Beside a lane that is alone.
    pub const NONE: Self = Self {
        cells: Vec::new(),
        nets: Vec::new(),
        series: Vec::new(),
        vias: Vec::new(),
        branches: Vec::new(),
        taps: Vec::new(),
    };
}

/// What is connected to a tap: the way from pin to die, and the capacitance there.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Port {
    pub lead: Lead,
    pub farad: f64,
}

/// Resistance beside each port for which the lines are solved. The solver of the ends takes it out again.
pub(super) const PORT_OHM: f64 = 50.0;

/// Lines between nodes: the starts of all, then their ends.
struct Piece {
    waves: Arc<Waves>,
    mm: f64,
    nodes: Vec<usize>,
}

pub(super) struct Channel {
    nodes: usize,
    pieces: Vec<Piece>,
    ohms: Vec<(usize, usize, f64)>,
    vias: Vec<([usize; 2], Arc<Via>)>,
    /// Windows, with the nodes before them, then those after.
    windows: Vec<(Vec<usize>, Arc<Passage>)>,
    /// Networks from files, with the node at each of their ports.
    files: Vec<(Vec<usize>, Arc<Measured>)>,
    /// Of both lanes.
    starts: [usize; 2],
    ends: [usize; 2],
    /// Nodes of the taps of both lanes in their order.
    taps: Vec<usize>,
    /// Ports by the nodes of their pin and their die.
    ports: Vec<([usize; 2], Port)>,
    pub has_loose: bool,
    /// Share of the way on which both run side by side.
    pub together: f64,
}

/// What an edge on each lane does at the ends of both: `waves[to][from]`.
pub(super) struct Answer {
    /// ns
    pub dt: f64,
    pub waves: [[Vec<f64>; 2]; 2],
}

/// Lines with no plane near them. A coarse estimate without loss.
pub(super) fn loose(shared: Option<[f64; 2]>) -> Waves {
    let n = if shared.is_some() { 2 } else { 1 };
    let of = |own: f64, both: f64| -> Vec<Vec<f64>> {
        (0..n)
            .map(|i| (0..n).map(|j| if i == j { own } else { both }).collect())
            .collect()
    };
    let [c, l] = shared.unwrap_or_default();
    Waves {
        c: of(LOOSE.c, -c),
        l: of(LOOSE.l, l),
        grown: of(0.0, 0.0),
        crowding: of(0.0, 0.0),
        steady_ohm: vec![1e-3; n],
        laminate: Laminate {
            permittivity: 1.0,
            loss_tangent: 0.0,
            known_at_ghz: 1.0,
        },
        foil: Foil::SMOOTH,
    }
}

/// Cells of a lane that are alike: from which to which, and the run of coupled lines they belong to.
struct Run {
    from: usize,
    to: usize,
    kind: Option<Shape>,
}

impl Channel {
    pub fn new(
        slicer: &Slicer,
        layout: &BoardLayout,
        lanes: &[Lane; 2],
        pitch: f64,
    ) -> Option<Self> {
        let [first, second] = lanes;
        let found = if second.cells.is_empty() {
            Joined::default()
        } else {
            let cells: [&[_]; 2] = [&first.cells, &second.cells];
            join(slicer, layout, cells, &second.nets, pitch, 0.0)?
        };
        #[allow(clippy::cast_precision_loss)]
        let together = found.beside.len() as f64 / found.quiet.len().max(1) as f64;
        let mut out = Self {
            nodes: 0,
            pieces: Vec::new(),
            ohms: Vec::new(),
            vias: Vec::new(),
            windows: Vec::new(),
            files: Vec::new(),
            starts: [0; 2],
            ends: [0; 2],
            taps: Vec::new(),
            ports: Vec::new(),
            has_loose: found.has_loose,
            together,
        };
        let coupled = coupled_runs(&found, lanes);
        // Everything that ends a piece of line, by lane.
        let mut cuts: [Vec<usize>; 2] = [0, 1].map(|k| {
            let lane = &lanes[k];
            let mut cuts = vec![0, lane.cells.len()];
            cuts.extend(lane.series.iter().map(|s| s.0 + 1));
            cuts.extend(lane.vias.iter().map(|v| v.0));
            for (leg, (from, branches)) in lane.branches.iter().enumerate() {
                let taps = lane.taps.iter().filter(|t| t.0 == leg).map(|t| t.1);
                let roots = branches.iter().map(|b| b.root).chain(taps);
                cuts.extend(roots.filter_map(|r| match r {
                    Root::Way(mm) => Some(cell_at(*from, mm, pitch, lane.cells.len())),
                    Root::Branch(_) => None,
                }));
            }
            cuts
        });
        // A cut within a coupled run cuts both lanes.
        let across = |k: usize, at: usize| -> Option<usize> {
            coupled.iter().find_map(|r| {
                let i = at.checked_sub(r.starts[k])?;
                (i <= r.cells).then(|| r.other(k, i))
            })
        };
        for k in [0, 1] {
            let more: Vec<usize> = cuts[k].iter().filter_map(|&at| across(k, at)).collect();
            cuts[1 - k].extend(more);
        }
        for r in &coupled {
            for k in [0, 1] {
                cuts[k].extend([r.starts[k], r.starts[k] + r.cells]);
            }
        }
        // A node on each side of every cut, which are the same if nothing is between them.
        let mut sides: [Vec<(usize, [usize; 2])>; 2] = [Vec::new(), Vec::new()];
        let mut halves: [Vec<([usize; 2], Arc<Passage>)>; 2] = [Vec::new(), Vec::new()];
        for k in [0, 1] {
            cuts[k].sort_unstable();
            cuts[k].dedup();
            for &at in &cuts[k] {
                let before = out.node();
                let ohm: f64 = lanes[k]
                    .series
                    .iter()
                    .filter(|s| s.0 + 1 == at && at < lanes[k].cells.len())
                    .map(|s| s.1)
                    .sum();
                let mut after = before;
                if ohm > 0.0 {
                    after = out.node();
                    out.ohms.push((before, after, ohm));
                }
                for (_, via) in lanes[k].vias.iter().filter(|v| v.0 == at) {
                    let next = out.node();
                    match via {
                        Through::Via(via) => out.vias.push(([after, next], Arc::clone(via))),
                        Through::Window(of) => halves[k].push(([after, next], Arc::clone(of))),
                    }
                    after = next;
                }
                sides[k].push((at, [before, after]));
            }
            out.starts[k] = sides[k].first()?.1[0];
            out.ends[k] = sides[k].last()?.1[1];
        }
        // The second lane has the other half of what the first has.
        let [first, mut second] = halves;
        for (a, of) in first {
            let mut nodes = a.to_vec();
            if of.lanes() == 2 {
                let mate = second.iter().position(|b| Arc::ptr_eq(&b.1, &of))?;
                let b = second.remove(mate).0;
                nodes = vec![a[0], b[0], a[1], b[1]];
            }
            out.windows.push((nodes, of));
        }
        for (b, of) in second {
            if of.lanes() == 2 {
                return None;
            }
            out.windows.push((b.to_vec(), of));
        }
        let node = |k: usize, at: usize, side: usize| -> Option<usize> {
            let i = sides[k].binary_search_by_key(&at, |s| s.0).ok()?;
            Some(sides[k][i].1[side])
        };
        #[allow(clippy::cast_precision_loss)]
        let long = |cells: usize| cells as f64 * pitch;

        for r in &coupled {
            let waves = match &r.kind {
                Some(shape) => slicer.waves(shape)?,
                None => Arc::new(loose(Some(r.shared))),
            };
            let inside: Vec<usize> = cuts[0]
                .iter()
                .copied()
                .filter(|&c| c >= r.starts[0] && c <= r.starts[0] + r.cells)
                .collect();
            for w in inside.windows(2) {
                let far = |at: usize| r.other(0, at - r.starts[0]);
                // The other lane may run the other way.
                let (a, b) = (far(w[0]), far(w[1]));
                let (side_a, side_b) = if a < b { (1, 0) } else { (0, 1) };
                out.pieces.push(Piece {
                    waves: Arc::clone(&waves),
                    mm: long(w[1] - w[0]),
                    nodes: vec![
                        node(0, w[0], 1)?,
                        node(1, a, side_a)?,
                        node(0, w[1], 0)?,
                        node(1, b, side_b)?,
                    ],
                });
            }
        }
        // What is on its own.
        for k in [0, 1] {
            let is_coupled = |at: usize| {
                coupled
                    .iter()
                    .any(|r| at >= r.starts[k] && at < r.starts[k] + r.cells)
            };
            for w in cuts[k].clone().windows(2) {
                if is_coupled(w[0]) {
                    continue;
                }
                let mut from = node(k, w[0], 1)?;
                for run in runs_of(slicer, layout, &lanes[k].cells, w[0], w[1]) {
                    let to = if run.to == w[1] {
                        node(k, w[1], 0)?
                    } else {
                        out.node()
                    };
                    let waves = run.kind.and_then(|s| slicer.waves(&s));
                    out.has_loose |= waves.is_none();
                    out.pieces.push(Piece {
                        waves: waves.unwrap_or_else(|| Arc::new(loose(None))),
                        mm: long(run.to - run.from),
                        nodes: vec![from, to],
                    });
                    from = to;
                }
            }
            let mut tips: Vec<Vec<usize>> = Vec::new();
            for (start, branches) in &lanes[k].branches {
                let mut ends: Vec<usize> = Vec::with_capacity(branches.len());
                for b in branches {
                    let from = match b.root {
                        Root::Way(mm) => {
                            node(k, cell_at(*start, mm, pitch, lanes[k].cells.len()), 1)?
                        }
                        Root::Branch(i) => *ends.get(i)?,
                    };
                    let to = out.node();
                    let middle = [0, 1].map(|a| (b.step.from[a] + b.step.to[a]) / 2.0);
                    let track = &layout.tracks[b.step.track];
                    let shape = slicer.beside(track, middle, None, 0.0).0;
                    out.pieces.push(Piece {
                        waves: slicer
                            .waves(&shape)
                            .unwrap_or_else(|| Arc::new(loose(None))),
                        mm: b.step.mm(),
                        nodes: vec![from, to],
                    });
                    ends.push(to);
                }
                tips.push(ends);
            }
            for &(leg, root) in &lanes[k].taps {
                out.taps.push(match root {
                    Root::Way(mm) => {
                        let start = lanes[k].branches.get(leg)?.0;
                        // The side of a part at which its leg is.
                        let at = cell_at(start, mm, pitch, lanes[k].cells.len());
                        node(k, at, usize::from(at == start))?
                    }
                    Root::Branch(i) => *tips.get(leg)?.get(i)?,
                });
            }
        }
        out.number_along();
        Some(out)
    }

    /// Put a network with two or four ports after the ends of both lanes. False if it has others.
    pub fn follow(&mut self, by: &Arc<Measured>) -> bool {
        let to = [self.node(), self.node()];
        let from = self.ends;
        if let Some(sides) = by.sides() {
            let mut nodes = vec![0; 4];
            for (port, node) in sides.into_iter().zip([from[0], from[1], to[0], to[1]]) {
                nodes[port] = node;
            }
            self.files.push((nodes, Arc::clone(by)));
        } else if by.ports() == 2 {
            for k in [0, 1] {
                self.files.push((vec![from[k], to[k]], Arc::clone(by)));
            }
        } else {
            return false;
        }
        self.ends = to;
        true
    }

    /// Connect something to each tap, in their order.
    pub fn connect(&mut self, ports: &[Port]) {
        self.ports = self
            .taps
            .clone()
            .iter()
            .zip(ports)
            .map(|(&pin, port)| ([pin, self.node()], *port))
            .collect();
        self.number_along();
    }

    /// Voltages at the dies for a current of 1 A that rises at each in turn: time step in ns, and `[into][at]` in
    /// one row. Every port has [`PORT_OHM`] beside it.
    pub fn seen_from_ports(&self, edge: &Edge) -> Option<(f64, Vec<Vec<f64>>)> {
        let dies: Vec<usize> = self.ports.iter().map(|p| p.0[1]).collect();
        edge.through_all(|s| {
            let mut circuit = self.circuit(s)?;
            for ([pin, die], port) in &self.ports {
                // In ns, so that henries and farads are nH and nF.
                let ohm = s * port.lead.henry * 1e9 + port.lead.ohm.max(0.01);
                circuit.join(*pin, Some(*die), ohm.inv());
                circuit.join(*pin, None, s * port.lead.farad * 1e9);
                circuit.join(*die, None, s * port.farad * 1e9 + 1.0 / PORT_OHM);
            }
            // The other lane, if there is none.
            for n in [self.starts[1], self.ends[1]] {
                circuit.join(n, None, Complex64::new(1e-9, 0.0));
            }
            let volts = circuit.volts(&dies)?;
            let row = |v: &Vec<Complex64>| dies.iter().map(|&d| v[d]).collect::<Vec<_>>();
            Some(volts.iter().flat_map(row).collect())
        })
    }

    fn node(&mut self) -> usize {
        self.nodes += 1;
        self.nodes - 1
    }

    /// Number the nodes by their distance from the starts, so that each has its neighbours near by
    /// and equations stay short.
    fn number_along(&mut self) {
        let mut mm = vec![f64::INFINITY; self.nodes];
        for s in self.starts {
            mm[s] = 0.0;
        }
        for _ in 0..self.nodes {
            let mut is_done = true;
            let links = self
                .pieces
                .iter()
                .flat_map(|p| {
                    let n = p.nodes.len() / 2;
                    (0..n).map(move |i| (p.nodes[i], p.nodes[n + i], p.mm))
                })
                .chain(self.ohms.iter().map(|o| (o.0, o.1, 1e-3)))
                .chain(self.vias.iter().map(|v| (v.0[0], v.0[1], 1e-3)))
                .chain(self.windows.iter().flat_map(|w| {
                    let n = w.0.len() / 2;
                    (0..n).map(move |i| (w.0[i], w.0[n + i], 1e-3))
                }))
                .chain(self.ports.iter().map(|p| (p.0[0], p.0[1], 1e-3)));
            for (a, b, long) in links {
                for (from, to) in [(a, b), (b, a)] {
                    if mm[from] + long < mm[to] - 1e-12 {
                        mm[to] = mm[from] + long;
                        is_done = false;
                    }
                }
            }
            if is_done {
                break;
            }
        }
        let mut order: Vec<usize> = (0..self.nodes).collect();
        order.sort_by(|&a, &b| mm[a].total_cmp(&mm[b]));
        let mut number = vec![0; self.nodes];
        for (new, &old) in order.iter().enumerate() {
            number[old] = new;
        }
        let renamed = self
            .pieces
            .iter_mut()
            .flat_map(|p| p.nodes.iter_mut())
            .chain(self.ohms.iter_mut().flat_map(|o| [&mut o.0, &mut o.1]))
            .chain(self.vias.iter_mut().flat_map(|v| v.0.iter_mut()))
            .chain(self.windows.iter_mut().flat_map(|w| w.0.iter_mut()))
            .chain(self.ports.iter_mut().flat_map(|p| p.0.iter_mut()))
            .chain(self.taps.iter_mut())
            .chain(self.starts.iter_mut())
            .chain(self.ends.iter_mut());
        for n in renamed {
            *n = number[*n];
        }
    }

    /// Everything between the ends.
    fn circuit(&self, s: Complex64) -> Option<Circuit> {
        let real = |v: f64| Complex64::new(v, 0.0);
        let mut circuit = Circuit::new(self.nodes);
        // The same lines come back many times along the way, and mostly with the same length.
        let mut known: Vec<(*const Waves, _)> = Vec::new();
        let mut last: Option<(usize, f64, _)> = None;
        for p in &self.pieces {
            let key = Arc::as_ptr(&p.waves);
            let i = known.iter().position(|k| k.0 == key).unwrap_or_else(|| {
                known.push((key, p.waves.at(s)));
                known.len() - 1
            });
            let is_last = |l: &(usize, f64, _)| l.0 == i && l.1.to_bits() == p.mm.to_bits();
            if !last.as_ref().is_some_and(is_last) {
                let (z, y) = &known[i].1;
                last = Some((i, p.mm, probio_field::ports::line(z, y, p.mm)?));
            }
            circuit.add(&last.as_ref()?.2, &p.nodes);
        }
        for &(a, b, ohm) in &self.ohms {
            circuit.join(a, Some(b), real(1.0 / ohm));
        }
        for (nodes, via) in &self.vias {
            circuit.add(&via.admittance(s)?, nodes);
        }
        for (nodes, of) in &self.windows {
            circuit.add(&of.admittance(s)?, nodes);
        }
        // The same for both halves, if it has two ports.
        let mut last: Option<(*const Measured, _)> = None;
        for (nodes, by) in &self.files {
            let key = Arc::as_ptr(by);
            if last.as_ref().map_or(true, |l| l.0 != key) {
                last = Some((key, by.admittance(s)?));
            }
            circuit.add(&last.as_ref()?.1, nodes);
        }
        Some(circuit)
    }

    /// Voltages at both ends for 1 V at the source of each lane in turn: `[to][from]` in one row.
    fn transfer(&self, s: Complex64, ends: Ends) -> Option<[Complex64; 4]> {
        let real = |v: f64| Complex64::new(v, 0.0);
        let mut circuit = self.circuit(s)?;
        let source = 1.0 / ends.source_ohm.max(0.1);
        for k in [0, 1] {
            circuit.join(self.starts[k], None, real(source));
            let load = s * ends.load_pf * 1e-3 + 1.0 / ends.load_ohm.max(0.1);
            circuit.join(self.ends[k], None, load);
        }
        let volts = circuit.volts(&self.starts)?;
        let at = |to: usize, from: usize| volts[from][self.ends[to]] * source;
        Some([at(0, 0), at(0, 1), at(1, 0), at(1, 1)])
    }

    /// `edge_ns` is the rise time from 10 to 90 %.
    pub fn answer(&self, ends: Ends, edge_ns: f64, until_ns: f64) -> Option<Answer> {
        let edge = Edge {
            ramp_ns: edge_ns / 0.59,
            until_ns,
        };
        let (dt, [a, b, c, d]) = edge.through(|s| self.transfer(s, ends))?;
        Some(Answer {
            dt,
            waves: [[a, b], [c, d]],
        })
    }
}

/// The cut that is nearest to a place on a leg.
pub(super) fn cell_at(from: usize, mm: f64, pitch: f64, cells: usize) -> usize {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let at = (mm / pitch).round().max(0.0) as usize;
    (from + at).min(cells)
}

/// Cells of both lanes that run side by side and are alike.
struct Coupled {
    /// First cell on each lane. The second lane counts up or down from it.
    starts: [usize; 2],
    cells: usize,
    is_reversed: bool,
    kind: Option<Shape>,
    /// pF/mm and nH/mm, where nothing better is known.
    shared: [f64; 2],
}

impl Coupled {
    /// The cut on the other lane that is across the `i`th of this one.
    const fn other(&self, k: usize, i: usize) -> usize {
        let i = if self.is_reversed { self.cells - i } else { i };
        self.starts[1 - k] + i
    }
}

fn coupled_runs(found: &Joined, lanes: &[Lane; 2]) -> Vec<Coupled> {
    let mut out: Vec<Coupled> = Vec::new();
    // Lanes don't run side by side through a resistor.
    let has_part = |k: usize, cell: usize| lanes[k].series.iter().any(|s| s.0 == cell);
    let mut last: Option<(usize, usize, i8)> = None;
    for (j, mate) in found.mates.iter().enumerate() {
        let Some(mate) = mate else {
            last = None;
            continue;
        };
        let kind = found.kinds[j];
        let shared = [mate.c, mate.l];
        let way = last.and_then(|(before, index, way)| {
            let step: i8 = if mate.index == index + 1 {
                1
            } else if index == mate.index + 1 {
                -1
            } else {
                return None;
            };
            let part = has_part(0, before) || has_part(1, index.min(mate.index));
            let run = out.last()?;
            let is_same = run.kind == kind && (kind.is_some() || same(run.shared, shared));
            (before + 1 == j && !part && is_same && (way == 0 || way == step)).then_some(step)
        });
        if let (Some(way), Some(run)) = (way, out.last_mut()) {
            run.cells += 1;
            if way < 0 {
                run.is_reversed = true;
                run.starts[1] = mate.index;
            }
            last = Some((j, mate.index, way));
        } else {
            out.push(Coupled {
                starts: [j, mate.index],
                cells: 1,
                is_reversed: false,
                kind,
                shared,
            });
            last = Some((j, mate.index, 0));
        }
    }
    out
}

fn same(a: [f64; 2], b: [f64; 2]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-9)
}

fn runs_of(
    slicer: &Slicer,
    layout: &BoardLayout,
    cells: &[(usize, Point)],
    from: usize,
    to: usize,
) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    for (i, &(track, at)) in cells.iter().enumerate().take(to).skip(from) {
        let (shape, lines) = slicer.beside(&layout.tracks[track], at, None, 0.0);
        let kind = lines.map(|_| shape);
        match out.last_mut().filter(|r| r.kind == kind) {
            Some(run) => run.to = i + 1,
            None => out.push(Run {
                from: i,
                to: i + 1,
                kind,
            }),
        }
    }
    out
}
