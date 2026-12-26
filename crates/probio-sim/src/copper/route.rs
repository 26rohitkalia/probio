//! The way of a net along its tracks, from the pad it starts at to the one furthest away.

use std::collections::BTreeMap;

use probio_kicad::layout::{distance, BoardLayout, Point};

/// Part of a track that lies on the way, in the direction of the way.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    pub track: usize,
    pub layer: usize,
    pub from: Point,
    pub to: Point,
}

impl Step {
    #[must_use]
    pub fn mm(&self) -> f64 {
        distance(self.from, self.to)
    }
}

/// What a branch grows from: a place on the way, by its distance from the start in mm, or the end
/// of another branch, by index.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Root {
    Way(f64),
    Branch(usize),
}

/// Part of a track that is not on the way, but joined to it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Branch {
    pub root: Root,
    pub step: Step,
}

/// The way between two pads.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub steps: Vec<Step>,
    /// Vias on the way, by index.
    pub vias: Vec<usize>,
    /// Its first and last pad, by index.
    pub ends: [usize; 2],
    /// Tracks of the net that are not on the way.
    pub aside_mm: f64,
    /// Those of them that hang on the way, each after what it grows from. What lies inside of a pad is
    /// left out.
    pub branches: Vec<Branch>,
}

impl Route {
    #[must_use]
    pub fn mm(&self) -> f64 {
        self.steps.iter().map(Step::mm).sum()
    }

    /// The same way from the other end.
    #[must_use]
    pub fn reversed(mut self) -> Self {
        self.steps.reverse();
        for s in &mut self.steps {
            std::mem::swap(&mut s.from, &mut s.to);
        }
        self.vias.reverse();
        self.ends.reverse();
        let mm = self.mm();
        for b in &mut self.branches {
            if let Root::Way(at) = &mut b.root {
                *at = mm - *at;
            }
        }
        self
    }
}

#[derive(Debug, Clone, Copy)]
enum Link {
    Step(Step),
    Via(usize),
    Joint,
}

struct Graph {
    /// Neighbour, length and what is in between, by node.
    links: Vec<Vec<(usize, f64, Link)>>,
}

impl Graph {
    fn node(&mut self) -> usize {
        self.links.push(Vec::new());
        self.links.len() - 1
    }

    fn join(&mut self, a: usize, b: usize, mm: f64, link: Link) {
        let back = match link {
            Link::Step(s) => Link::Step(Step {
                from: s.to,
                to: s.from,
                ..s
            }),
            other => other,
        };
        self.links[a].push((b, mm, link));
        self.links[b].push((a, mm, back));
    }

    /// Distance to every node from the nearest of these, and the link each was reached by.
    fn from(&self, starts: &[usize]) -> Vec<(f64, Option<(usize, Link)>)> {
        let mut best = vec![(f64::INFINITY, None); self.links.len()];
        let mut done = vec![false; self.links.len()];
        for &s in starts {
            best[s].0 = 0.0;
        }
        // Nets have few nodes, and a queue would cost more than it saves.
        while let Some(at) = (0..best.len())
            .filter(|&i| !done[i] && best[i].0.is_finite())
            .min_by(|&a, &b| best[a].0.total_cmp(&best[b].0))
        {
            done[at] = true;
            for &(to, mm, link) in &self.links[at] {
                let mm = best[at].0 + mm;
                if mm < best[to].0 {
                    best[to] = (mm, Some((at, link)));
                }
            }
        }
        best
    }
}

/// Everything that hangs on a way through these nodes, each with its distance from the start.
fn branches(
    layout: &BoardLayout,
    pads: &[usize],
    graph: &Graph,
    way: &[(usize, f64)],
) -> Vec<Branch> {
    let nodes: Vec<usize> = way.iter().map(|n| n.0).collect();
    let reach = graph.from(&nodes);
    let mut roots: Vec<Option<Root>> = vec![None; graph.links.len()];
    for &(node, mm) in way {
        roots[node] = Some(Root::Way(mm));
    }
    let mut order: Vec<usize> = (0..reach.len())
        .filter(|&n| reach[n].0.is_finite() && roots[n].is_none())
        .collect();
    order.sort_by(|&a, &b| reach[a].0.total_cmp(&reach[b].0));
    let in_pad = |s: &Step| {
        pads.iter().map(|&p| &layout.pads[p]).any(|p| {
            p.layers.contains(&s.layer) && p.contains(s.from, 0.0) && p.contains(s.to, 0.0)
        })
    };
    let mut out = Vec::new();
    for n in order {
        let Some((before, link)) = reach[n].1 else {
            continue;
        };
        let Some(root) = roots[before] else { continue };
        roots[n] = Some(match link {
            Link::Step(step) if step.mm() > 1e-3 && !in_pad(&step) => {
                out.push(Branch { root, step });
                Root::Branch(out.len() - 1)
            }
            _ => root,
        });
    }
    out
}

/// How far along a line a point is, from 0 to 1, and how far off it.
pub(super) fn along(from: Point, to: Point, p: Point) -> (f64, f64) {
    let d = [to[0] - from[0], to[1] - from[1]];
    let square = d[0] * d[0] + d[1] * d[1];
    let k = if square > 0.0 {
        (((p[0] - from[0]) * d[0] + (p[1] - from[1]) * d[1]) / square).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (k, distance(p, [from[0] + k * d[0], from[1] + k * d[1]]))
}

/// The longest of the shortest ways between two pads of a net, starting at one of `first` if it can.
/// None if its tracks join no two pads, as where a zone does it.
#[must_use]
pub fn route(layout: &BoardLayout, net: usize, first: &[usize]) -> Option<Route> {
    route_to(layout, net, first, &[])
}

/// The same, ending at one of `last` if any of them can be reached.
#[must_use]
pub fn route_to(
    layout: &BoardLayout,
    net: usize,
    first: &[usize],
    last: &[usize],
) -> Option<Route> {
    let tracks: Vec<usize> = (0..layout.tracks.len())
        .filter(|&i| layout.tracks[i].net == net)
        .collect();
    let vias: Vec<usize> = (0..layout.vias.len())
        .filter(|&i| layout.vias[i].net == net)
        .collect();
    let pads: Vec<usize> = (0..layout.pads.len())
        .filter(|&i| layout.pads[i].net == Some(net))
        .collect();
    let mut graph = Graph { links: Vec::new() };
    let pad_nodes: Vec<usize> = pads.iter().map(|_| graph.node()).collect();
    // A via has a node on each layer that something meets it on.
    let mut via_nodes: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    // Places on tracks where something is, by layer.
    let mut spots: Vec<(usize, Point, f64, usize)> = Vec::new();

    for (k, &i) in tracks.iter().enumerate() {
        let t = &layout.tracks[i];
        // Everything that touches this track, in order along it.
        let mut stops: Vec<(f64, Option<usize>)> = vec![(0.0, None), (1.0, None)];
        for (p, &pad) in pads.iter().enumerate() {
            let pad = &layout.pads[pad];
            if !pad.layers.contains(&t.layer) {
                continue;
            }
            for (at, end) in [(0.0, t.from), (1.0, t.to)] {
                if pad.contains(end, 0.0) {
                    stops.push((at, Some(pad_nodes[p])));
                }
            }
            let (at, off) = along(t.from, t.to, pad.at);
            if off < t.width / 2.0 && at > 0.0 && at < 1.0 {
                stops.push((at, Some(pad_nodes[p])));
            }
        }
        for &v in &vias {
            let via = &layout.vias[v];
            if t.layer < via.layers.0 || t.layer > via.layers.1 {
                continue;
            }
            let (at, off) = along(t.from, t.to, via.at);
            if off < via.size / 2.0 {
                let node = *via_nodes
                    .entry((v, t.layer))
                    .or_insert_with(|| graph.node());
                stops.push((at, Some(node)));
            }
        }
        for (_, &j) in tracks.iter().enumerate().filter(|(j, _)| *j != k) {
            let o = &layout.tracks[j];
            if o.layer != t.layer {
                continue;
            }
            for end in [o.from, o.to] {
                let (at, off) = along(t.from, t.to, end);
                if off < t.width / 2.0 {
                    stops.push((at, None));
                }
            }
        }
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        let long = distance(t.from, t.to);
        let place = |at: f64| {
            [
                t.from[0] + at * (t.to[0] - t.from[0]),
                t.from[1] + at * (t.to[1] - t.from[1]),
            ]
        };
        let mut before: Option<(f64, usize)> = None;
        for (at, meets) in stops {
            let node = match before {
                Some((was, node)) if (at - was) * long < 1e-4 => node,
                _ => {
                    let node = graph.node();
                    if let Some((was, last)) = before {
                        let step = Step {
                            track: i,
                            layer: t.layer,
                            from: place(was),
                            to: place(at),
                        };
                        graph.join(last, node, step.mm(), Link::Step(step));
                    }
                    spots.push((t.layer, place(at), t.width / 2.0, node));
                    before = Some((at, node));
                    node
                }
            };
            if let Some(other) = meets {
                graph.join(node, other, 1e-6, Link::Joint);
            }
        }
    }
    // Ends that lie on each other.
    for (k, a) in spots.iter().enumerate() {
        for b in &spots[..k] {
            let (off, half) = (distance(a.1, b.1), a.2.max(b.2));
            if a.0 == b.0 && off < half {
                // Ends that only overlap are joined where nothing else does it. The short pieces of an arc
                // overlap too, and have to be walked one after the other.
                let detour = if off < 1e-3 { 0.0 } else { 8.0 * half };
                graph.join(a.3, b.3, off + detour + 1e-6, Link::Joint);
            }
        }
    }
    // Through the board. A via counts as long as the board is thick, so that a way without one is preferred.
    let nodes: Vec<((usize, usize), usize)> = via_nodes.into_iter().collect();
    for w in nodes.windows(2) {
        let (((a, upper), from), ((b, lower), to)) = (w[0], w[1]);
        if a == b {
            let mm = layout.layers[lower].depth_mm - layout.layers[upper].depth_mm;
            graph.join(from, to, mm.max(0.01), Link::Via(a));
        }
    }

    let whole: f64 = tracks
        .iter()
        .map(|&i| distance(layout.tracks[i].from, layout.tracks[i].to))
        .sum();
    let starts: Vec<usize> = {
        let wanted: Vec<usize> = (0..pads.len())
            .filter(|&p| first.contains(&pads[p]))
            .collect();
        if wanted.is_empty() {
            (0..pads.len()).collect()
        } else {
            wanted
        }
    };
    let mut best: Option<(f64, Route)> = None;
    for a in starts {
        let reach = graph.from(&[pad_nodes[a]]);
        let can = |b: &usize| *b != a && reach[pad_nodes[*b]].0.is_finite();
        let is_named = |b: &usize| last.contains(&pads[*b]);
        let has_named = (0..pads.len()).any(|b| can(&b) && is_named(&b));
        let furthest = (0..pads.len())
            .filter(|b| can(b) && (!has_named || is_named(b)))
            .max_by(|&x, &y| reach[pad_nodes[x]].0.total_cmp(&reach[pad_nodes[y]].0));
        let Some(b) = furthest else { continue };
        let mm = reach[pad_nodes[b]].0;
        if best.as_ref().is_some_and(|k| k.0 >= mm) {
            continue;
        }
        let (mut steps, mut through) = (Vec::new(), Vec::new());
        let mut at = pad_nodes[b];
        let mut nodes = vec![(at, 0.0)];
        while let Some((last, link)) = reach[at].1 {
            let mm = match link {
                Link::Step(s) => s.mm(),
                _ => 0.0,
            };
            nodes.push((last, nodes[nodes.len() - 1].1 + mm));
            match link {
                Link::Step(s) => steps.push(s),
                Link::Via(v) if through.last() != Some(&v) => through.push(v),
                Link::Via(_) | Link::Joint => {}
            }
            at = last;
        }
        steps.reverse();
        through.reverse();
        if steps.is_empty() {
            continue;
        }
        let on_way: f64 = steps.iter().map(Step::mm).sum();
        // They were gone through from the end.
        for n in &mut nodes {
            n.1 = on_way - n.1;
        }
        best = Some((
            mm,
            Route {
                steps,
                vias: through,
                ends: [pads[a], pads[b]],
                aside_mm: (whole - on_way).max(0.0),
                branches: branches(layout, &pads, &graph, &nodes),
            },
        ));
    }
    best.map(|b| b.1)
}
