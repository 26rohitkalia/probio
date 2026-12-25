//! A net's filled zones on one layer, as squares of copper that grow away from edges and contacts.

use probio_kicad::layout::{BoardLayout, Point};

/// The smallest square. Finer than the narrowest spokes KiCad draws.
const FINEST_MM: f64 = 0.1;
/// Large boards get a coarser grid, so that the work stays bounded.
const MOST_CELLS: f64 = 1.5e6;
/// Squares grow to 2^5 = 32 times the finest.
const LEVELS: usize = 5;
/// No copper here.
const NONE: u32 = u32::MAX;

pub(super) struct Sheet {
    pub layer: usize,
    origin: Point,
    pitch: f64,
    columns: usize,
    rows: usize,
    copper: Vec<bool>,
    /// Number of the island each copper cell is part of.
    island: Vec<u32>,
}

pub(super) struct Mesh {
    /// The middle of each cell.
    pub cells: Vec<Point>,
    /// How wide each cell is, in mm.
    pub widths: Vec<f64>,
    /// Cells and how many squares wide the copper between them is for its length.
    pub edges: Vec<(usize, usize, f64)>,
    pub contacts: Vec<(usize, Vec<usize>)>,
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn index(at: f64, limit: usize) -> usize {
    at.max(0.0).min(limit as f64) as usize
}

#[allow(clippy::cast_precision_loss)]
const fn real(n: usize) -> f64 {
    n as f64
}

/// The cells of a grid whose middle is inside an outline, as runs along its rows.
pub(super) fn spans(
    outline: &[Point],
    low: Point,
    pitch: f64,
    columns: usize,
    rows: usize,
    mut found: impl FnMut(usize, std::ops::Range<usize>),
) {
    let Some(&end) = outline.last() else {
        return;
    };
    let mut crossings: Vec<Vec<f64>> = vec![Vec::new(); rows];
    let mut before = end;
    for &p in outline {
        let (a, b) = if before[1] < p[1] {
            (before, p)
        } else {
            (p, before)
        };
        let first = index(((a[1] - low[1]) / pitch - 0.5).ceil(), rows);
        for (row, line) in crossings.iter_mut().enumerate().skip(first) {
            let y = low[1] + (real(row) + 0.5) * pitch;
            if y >= b[1] {
                break;
            }
            line.push(a[0] + (b[0] - a[0]) * (y - a[1]) / (b[1] - a[1]));
        }
        before = p;
    }
    for (row, line) in crossings.iter_mut().enumerate() {
        line.sort_by(f64::total_cmp);
        for pair in line.chunks_exact(2) {
            let from = index(((pair[0] - low[0]) / pitch - 0.5).ceil(), columns);
            let to = index(((pair[1] - low[0]) / pitch - 0.5).ceil(), columns);
            if from < to {
                found(row, from..to);
            }
        }
    }
}

impl Sheet {
    /// None if the net has no zone on this layer.
    pub fn draw(board: &BoardLayout, net: usize, layer: usize) -> Option<Self> {
        let fills = || {
            board
                .fills
                .iter()
                .filter(move |f| f.net == net && f.layer == layer)
        };
        let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for p in fills().flat_map(|f| &f.outline) {
            for k in 0..2 {
                low[k] = low[k].min(p[k]);
                high[k] = high[k].max(p[k]);
            }
        }
        if low[0] >= high[0] || low[1] >= high[1] {
            return None;
        }
        let (w, h) = (high[0] - low[0], high[1] - low[1]);
        let pitch = FINEST_MM.max((w * h / MOST_CELLS).sqrt());
        let columns = index((w / pitch).ceil(), usize::MAX) + 1;
        let rows = index((h / pitch).ceil(), usize::MAX) + 1;
        let mut copper = vec![false; columns * rows];
        for fill in fills() {
            spans(&fill.outline, low, pitch, columns, rows, |row, run| {
                copper[row * columns + run.start..row * columns + run.end].fill(true);
            });
        }
        let mut island = vec![0; copper.len()];
        let mut count = 0;
        let mut stack = Vec::new();
        for first in 0..copper.len() {
            if !copper[first] || island[first] != 0 {
                continue;
            }
            count += 1;
            island[first] = count;
            stack.push(first);
            while let Some(i) = stack.pop() {
                let x = i % columns;
                for (there, on_board) in [
                    (i.wrapping_sub(1), x > 0),
                    (i + 1, x + 1 < columns),
                    (i.wrapping_sub(columns), i >= columns),
                    (i + columns, i + columns < copper.len()),
                ] {
                    if on_board && copper[there] && island[there] == 0 {
                        island[there] = count;
                        stack.push(there);
                    }
                }
            }
        }
        Some(Self {
            layer,
            origin: low,
            pitch,
            columns,
            rows,
            copper,
            island,
        })
    }

    /// The island of copper at a point.
    pub fn island(&self, p: Point) -> Option<u32> {
        if p[0] < self.origin[0] || p[1] < self.origin[1] {
            return None;
        }
        let x = index((p[0] - self.origin[0]) / self.pitch, self.columns);
        let y = index((p[1] - self.origin[1]) / self.pitch, self.rows);
        let inside = x < self.columns && y < self.rows;
        inside
            .then(|| self.island[y * self.columns + x])
            .filter(|&i| i != 0)
    }

    /// Copper cells around a point whose middle passes a test.
    pub fn cells(&self, at: Point, reach: f64, test: impl Fn(Point) -> bool) -> Vec<usize> {
        let span = |k: usize, limit: usize| {
            let from = (at[k] - reach - self.origin[k]) / self.pitch;
            let to = (at[k] + reach - self.origin[k]) / self.pitch;
            index(from.floor(), limit)..index((to + 1.0).ceil(), limit)
        };
        let columns = span(0, self.columns);
        span(1, self.rows)
            .flat_map(|y| columns.clone().map(move |x| (x, y)))
            .filter(|&(x, y)| {
                self.copper[y * self.columns + x]
                    && test([
                        self.origin[0] + (real(x) + 0.5) * self.pitch,
                        self.origin[1] + (real(y) + 0.5) * self.pitch,
                    ])
            })
            .map(|(x, y)| y * self.columns + x)
            .collect()
    }

    /// Copper cells in a circle, or the one at its centre if it is smaller than a cell.
    pub fn disc(&self, at: Point, radius: f64) -> Vec<usize> {
        let radius = radius.max(self.pitch * 0.71);
        self.cells(at, radius, |p| (p[0] - at[0]).hypot(p[1] - at[1]) <= radius)
    }

    /// Merge cells into larger ones where nothing happens. `contacts` come as fine cells and are
    /// returned as cells of the mesh.
    pub fn mesh(&self, contacts: &[(usize, Vec<usize>)]) -> Mesh {
        let mut touched = vec![false; self.copper.len()];
        for &cell in contacts.iter().flat_map(|(_, cells)| cells) {
            touched[cell] = true;
        }
        // Per level: which squares are whole copper, and which hold a contact.
        let mut levels = vec![(self.columns, self.rows, self.copper.clone(), touched)];
        for _ in 0..LEVELS {
            let (w, h, whole, touched) = &levels[levels.len() - 1];
            let (nw, nh) = (w.div_ceil(2), h.div_ceil(2));
            let any = |x: usize, y: usize| {
                (0..4).any(|k| {
                    let (cx, cy) = (2 * x + k % 2, 2 * y + k / 2);
                    cx < *w && cy < *h && touched[cy * w + cx]
                })
            };
            let next_touched: Vec<bool> = (0..nw * nh).map(|i| any(i % nw, i / nw)).collect();
            let next_whole = (0..nw * nh)
                .map(|i| {
                    let (x, y) = (i % nw, i / nw);
                    (0..4).all(|k| {
                        let (cx, cy) = (2 * x + k % 2, 2 * y + k / 2);
                        cx < *w && cy < *h && whole[cy * w + cx]
                    }) && !(y.saturating_sub(1)..(y + 2).min(nh)).any(|ny| {
                        (x.saturating_sub(1)..(x + 2).min(nw)).any(|nx| next_touched[ny * nw + nx])
                    })
                })
                .collect();
            levels.push((nw, nh, next_whole, next_touched));
        }

        let mut cell_of = vec![NONE; self.copper.len()];
        let mut sizes: Vec<usize> = Vec::new();
        let mut cells = Vec::new();
        for (level, (w, h, whole, _)) in levels.iter().enumerate().rev() {
            let size = 1_usize << level;
            for y in 0..*h {
                for x in 0..*w {
                    if !whole[y * w + x] || cell_of[y * size * self.columns + x * size] != NONE {
                        continue;
                    }
                    let id = u32::try_from(sizes.len()).unwrap_or(NONE - 1);
                    sizes.push(size);
                    let middle = |k: usize| (real(k) + 0.5) * real(size) * self.pitch;
                    cells.push([self.origin[0] + middle(x), self.origin[1] + middle(y)]);
                    for row in y * size..(y + 1) * size {
                        let start = row * self.columns + x * size;
                        cell_of[start..start + size].fill(id);
                    }
                }
            }
        }
        let mut edges: Vec<(usize, usize, f64)> = Vec::new();
        let mut meet = |a: u32, b: u32| {
            if a == b || a == NONE || b == NONE {
                return;
            }
            let (a, b) = (a as usize, b as usize);
            let width = 2.0 / real(sizes[a] + sizes[b]);
            match edges.last_mut() {
                Some((p, q, g)) if *p == a && *q == b => *g += width,
                _ => edges.push((a, b, width)),
            }
        };
        for y in 0..self.rows {
            for x in 1..self.columns {
                let i = y * self.columns + x;
                meet(cell_of[i - 1], cell_of[i]);
            }
        }
        for i in self.columns..cell_of.len() {
            meet(cell_of[i - self.columns], cell_of[i]);
        }
        Mesh {
            cells,
            widths: sizes.iter().map(|&s| real(s) * self.pitch).collect(),
            edges,
            contacts: contacts
                .iter()
                .map(|(node, cells)| {
                    let cells = cells.iter().map(|&c| cell_of[c] as usize).collect();
                    (*node, cells)
                })
                .collect(),
        }
    }
}
