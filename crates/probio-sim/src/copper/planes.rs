//! Where a board has ground and supply copper, and how a return current finds its way through it.

use std::collections::VecDeque;

use probio_kicad::layout::{BoardLayout, Point};

use super::grid::spans;

/// Finer than any gap between planes that matters.
const FINEST_MM: f64 = 0.25;
const MOST_CELLS: f64 = 4e5;
/// A longer way round than this is no way at all.
pub(super) const LOST_MM: f64 = 120.0;

/// Ground or supply copper: its layer and its net on the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Plane {
    pub layer: usize,
    pub net: usize,
}

pub(super) struct Planes {
    pub origin: Point,
    pub pitch: f64,
    pub columns: usize,
    pub rows: usize,
    /// By layer: the net of each cell plus one, and the way to the nearest copper in fifths of a cell.
    layers: Vec<(Vec<u16>, Vec<u16>)>,
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(super) fn whole(v: f64) -> usize {
    v.max(0.0) as usize
}

#[allow(clippy::cast_precision_loss)]
const fn real(n: usize) -> f64 {
    n as f64
}

/// The box around the edge of a board, or around its copper if it has none.
pub(super) fn extent(board: &BoardLayout) -> Option<[Point; 2]> {
    let mut all: Vec<Point> = board.edges.iter().flatten().copied().collect();
    if all.is_empty() {
        all = board
            .tracks
            .iter()
            .flat_map(|t| [t.from, t.to])
            .chain(board.pads.iter().map(|p| p.at))
            .chain(board.fills.iter().flat_map(|f| f.outline.iter().copied()))
            .collect();
    }
    let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in all {
        for k in 0..2 {
            low[k] = low[k].min(p[k]);
            high[k] = high[k].max(p[k]);
        }
    }
    (low[0] < high[0] && low[1] < high[1]).then_some([low, high])
}

impl Planes {
    /// Zones of these nets, and tracks of those that are ground.
    pub fn draw(board: &BoardLayout, quiet: &[usize], ground: &[usize]) -> Option<Self> {
        let [low, high] = extent(board)?;
        let (w, h) = (high[0] - low[0], high[1] - low[1]);
        let pitch = FINEST_MM.max((w * h / MOST_CELLS).sqrt());
        let (columns, rows) = (whole((w / pitch).ceil()) + 1, whole((h / pitch).ceil()) + 1);
        let mut layers = vec![(vec![0_u16; columns * rows], Vec::new()); board.layers.len()];
        let id = |net: usize| u16::try_from(net + 1).unwrap_or(0);
        for f in board.fills.iter().filter(|f| quiet.contains(&f.net)) {
            let Some((cells, _)) = layers.get_mut(f.layer) else {
                continue;
            };
            spans(&f.outline, low, pitch, columns, rows, |row, run| {
                cells[row * columns + run.start..row * columns + run.end].fill(id(f.net));
            });
        }
        for t in board.tracks.iter().filter(|t| ground.contains(&t.net)) {
            let Some((cells, _)) = layers.get_mut(t.layer) else {
                continue;
            };
            let long = (t.to[0] - t.from[0]).hypot(t.to[1] - t.from[1]);
            let steps = whole(long / pitch * 2.0) + 1;
            for i in 0..=steps {
                let k = real(i) / real(steps);
                let x = whole((t.from[0] + k * (t.to[0] - t.from[0]) - low[0]) / pitch);
                let y = whole((t.from[1] + k * (t.to[1] - t.from[1]) - low[1]) / pitch);
                if x < columns && y < rows {
                    cells[y * columns + x] = id(t.net);
                }
            }
        }
        for (cells, near) in &mut layers {
            *near = distances(cells, columns);
        }
        Some(Self {
            origin: low,
            pitch,
            columns,
            rows,
            layers,
        })
    }

    pub fn cell(&self, p: Point) -> usize {
        let x = whole((p[0] - self.origin[0]) / self.pitch).min(self.columns - 1);
        let y = whole((p[1] - self.origin[1]) / self.pitch).min(self.rows - 1);
        y * self.columns + x
    }

    /// How far it is sideways to copper on a layer. None if there is none on it.
    pub fn sideways(&self, layer: usize, cell: usize) -> Option<f64> {
        let steps = *self.layers.get(layer)?.1.get(cell)?;
        (steps < u16::MAX).then(|| f64::from(steps) / 5.0 * self.pitch)
    }

    pub fn net(&self, layer: usize, cell: usize) -> Option<usize> {
        usize::from(self.layers[layer].0[cell]).checked_sub(1)
    }

    /// The copper at a place, or next to it.
    fn on(&self, plane: Plane, cell: usize) -> Option<usize> {
        let cells = &self.layers[plane.layer].0;
        let want = u16::try_from(plane.net + 1).ok()?;
        let (x, y) = (cell % self.columns, cell / self.columns);
        (0..3_usize).find_map(|r| {
            (y.saturating_sub(r)..=(y + r).min(self.rows - 1))
                .flat_map(|y| {
                    (x.saturating_sub(r)..=(x + r).min(self.columns - 1)).map(move |x| (x, y))
                })
                .map(|(x, y)| y * self.columns + x)
                .find(|&c| cells[c] == want)
        })
    }

    /// The shortest way through one plane, in mm. None if there is none.
    pub fn way(&self, plane: Plane, from: Point, to: Point) -> Option<f64> {
        let cells = &self.layers[plane.layer].0;
        let from = self.on(plane, self.cell(from))?;
        let to = self.on(plane, self.cell(to))?;
        let want = cells[from];
        // Straight and slanted steps in turns fall at most 12 % short of the real distance.
        let limit = whole(LOST_MM / self.pitch);
        let mut seen = vec![u32::MAX; cells.len()];
        seen[from] = 0;
        let mut open = VecDeque::from([from]);
        while let Some(c) = open.pop_front() {
            if c == to {
                break;
            }
            let far = seen[c] + 1;
            if far as usize > limit {
                break;
            }
            let (x, y) = (c % self.columns, c / self.columns);
            let is_slanted = far % 2 == 0;
            for (dx, dy) in [
                (-1_isize, 0_isize),
                (1, 0),
                (0, -1),
                (0, 1),
                (-1, -1),
                (1, 1),
                (-1, 1),
                (1, -1),
            ] {
                if dx != 0 && dy != 0 && !is_slanted {
                    continue;
                }
                let (Some(nx), Some(ny)) = (x.checked_add_signed(dx), y.checked_add_signed(dy))
                else {
                    continue;
                };
                let n = ny * self.columns + nx;
                if nx < self.columns && ny < self.rows && cells[n] == want && seen[n] == u32::MAX {
                    seen[n] = far;
                    open.push_back(n);
                }
            }
        }
        (seen[to] != u32::MAX).then(|| f64::from(seen[to]) * self.pitch)
    }
}

/// How far each cell is from the nearest one with copper, in fifths of a cell (chamfer 5-7).
fn distances(cells: &[u16], columns: usize) -> Vec<u16> {
    let mut d: Vec<u16> = cells
        .iter()
        .map(|&c| if c == 0 { u16::MAX } else { 0 })
        .collect();
    let rows = cells.len() / columns;
    let relax = |d: &mut Vec<u16>, i: usize, j: usize, step: u16| {
        d[i] = d[i].min(d[j].saturating_add(step));
    };
    for y in 0..rows {
        for x in 0..columns {
            let i = y * columns + x;
            if x > 0 {
                relax(&mut d, i, i - 1, 5);
            }
            if y > 0 {
                relax(&mut d, i, i - columns, 5);
                if x > 0 {
                    relax(&mut d, i, i - columns - 1, 7);
                }
                if x + 1 < columns {
                    relax(&mut d, i, i - columns + 1, 7);
                }
            }
        }
    }
    for y in (0..rows).rev() {
        for x in (0..columns).rev() {
            let i = y * columns + x;
            if x + 1 < columns {
                relax(&mut d, i, i + 1, 5);
            }
            if y + 1 < rows {
                relax(&mut d, i, i + columns, 5);
                if x + 1 < columns {
                    relax(&mut d, i, i + columns + 1, 7);
                }
                if x > 0 {
                    relax(&mut d, i, i + columns - 1, 7);
                }
            }
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use probio_kicad::layout::{CopperLayer, Fill};

    /// A plane of 60 by 40 mm with a slot from its lower edge up to `open` mm below the upper one.
    fn slotted(open: f64) -> Planes {
        let line = |a: Point, b: Point| vec![a, b];
        let c = 40.0 - open;
        let board = BoardLayout {
            layers: vec![CopperLayer {
                name: "F.Cu".into(),
                thickness_mm: 0.035,
                depth_mm: 0.0,
                below: None,
            }],
            nets: vec!["GND".into()],
            fills: vec![Fill {
                net: 0,
                layer: 0,
                outline: vec![
                    [0.0, 0.0],
                    [29.0, 0.0],
                    [29.0, c],
                    [31.0, c],
                    [31.0, 0.0],
                    [60.0, 0.0],
                    [60.0, 40.0],
                    [0.0, 40.0],
                ],
            }],
            edges: vec![
                line([0.0, 0.0], [60.0, 0.0]),
                line([60.0, 0.0], [60.0, 40.0]),
            ],
            ..BoardLayout::default()
        };
        Planes::draw(&board, &[0], &[]).unwrap()
    }

    #[test]
    fn a_return_current_goes_round_a_slot() {
        let p = slotted(10.0);
        let plane = Plane { layer: 0, net: 0 };
        let way = p.way(plane, [28.0, 5.0], [32.0, 5.0]).unwrap();
        // Up 25 mm, over 4 and down again. Slanted steps save a little.
        assert!((way - 54.0).abs() < 4.0, "{way}");
        let straight = p.way(plane, [10.0, 35.0], [50.0, 35.0]).unwrap();
        assert!((straight - 40.0).abs() < 1.0, "{straight}");
        assert!(slotted(0.0).way(plane, [28.0, 5.0], [32.0, 5.0]).is_none());
        // In the middle of the slot, copper is a millimetre away.
        let side = p.sideways(0, p.cell([30.0, 5.0])).unwrap();
        assert!((side - 1.0).abs() < 0.3, "{side}");
        assert!(p.sideways(0, p.cell([10.0, 10.0])).unwrap() < 1e-9);
        assert_eq!(p.net(0, p.cell([10.0, 10.0])), Some(0));
    }
}
