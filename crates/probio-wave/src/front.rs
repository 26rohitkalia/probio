//! Sparse Cholesky factorisation of a matrix that is a sum over small elements.
//!
//! The elements are cut in halves again and again. Unknowns that both halves share are eliminated
//! last, so every piece needs only a dense matrix of its own unknowns and those of its rim.

/// An unknown that is held at 0.
pub const HELD: u32 = u32::MAX;
/// Pieces of so many elements are not cut any further.
const SMALL: usize = 8;
/// Columns that are eliminated together.
const BLOCK: usize = 64;

/// A piece of the mesh: its own unknowns, then those of its rim, which belong to larger pieces.
#[derive(Debug, Default)]
struct Piece {
    unknowns: Vec<u32>,
    own: usize,
    /// In how many elements of the piece each unknown of the rim is.
    seen: Vec<u32>,
    halves: Option<[usize; 2]>,
    elements: Vec<u32>,
    /// Columns of the own unknowns, over all rows. Short numbers, as what is solved only spans a space
    /// in which the equations are then taken exactly.
    lower: Vec<f32>,
}

#[derive(Debug)]
pub struct Factor {
    /// Halves come before what they are halves of.
    pieces: Vec<Piece>,
    size: usize,
}

/// The elements of the mesh.
pub trait Elements: Sync {
    fn count(&self) -> usize;
    fn middle(&self, element: usize) -> [f64; 3];
    /// `HELD` for those at 0.
    fn unknowns(&self, element: usize) -> &[u32];
    /// The whole matrix of an element, by row.
    fn matrix(&self, element: usize, out: &mut Vec<f64>);
}

/// Scratch for the cuts.
struct Marks {
    /// In how many elements each unknown is.
    uses: Vec<u32>,
    count: Vec<u32>,
}

impl Factor {
    /// None if the matrix is not positive definite.
    pub fn new(of: &dyn Elements, size: usize) -> Option<Self> {
        let mut out = Self::plan(of, size);
        out.eliminate(of)?;
        Some(out)
    }

    /// The pieces without their numbers.
    pub fn plan(of: &dyn Elements, size: usize) -> Self {
        let mut marks = Marks {
            uses: vec![0; size],
            count: vec![0; size],
        };
        for e in 0..of.count() {
            for &u in of.unknowns(e).iter().filter(|u| **u != HELD) {
                marks.uses[u as usize] += 1;
            }
        }
        let mut out = Self {
            pieces: Vec::new(),
            size,
        };
        let all = (0..u32::try_from(of.count()).unwrap_or(HELD)).collect();
        out.cut(of, all, &mut marks);
        out
    }

    /// Cut a set of elements. Returns the place of its piece.
    fn cut(&mut self, of: &dyn Elements, mut elements: Vec<u32>, marks: &mut Marks) -> usize {
        let mut piece = Piece::default();
        let mut found: Vec<u32> = Vec::new();
        if elements.len() > SMALL {
            // Try the middle in each direction and take the cut that leaves the smallest rim.
            let middle = elements.len() / 2;
            let mut best: Option<(usize, Vec<u32>)> = None;
            for k in 0..3 {
                let at = |e: &u32| of.middle(*e as usize)[k];
                elements
                    .select_nth_unstable_by(middle, |a, b| at(a).total_cmp(&at(b)).then(a.cmp(b)));
                let shared = shared(of, elements.split_at(middle), marks);
                if best.as_ref().map_or(true, |b| shared < b.0) {
                    best = Some((shared, elements.clone()));
                }
            }
            let mut first = best.map_or(elements, |b| b.1);
            let second = first.split_off(middle);
            let halves = [first, second].map(|half| self.cut(of, half, marks));
            for h in halves {
                let half = &self.pieces[h];
                for (&u, seen) in half.unknowns[half.own..].iter().zip(&half.seen) {
                    let count = &mut marks.count[u as usize];
                    if *count == 0 {
                        found.push(u);
                    }
                    *count += seen;
                }
            }
            piece.halves = Some(halves);
        } else {
            for &e in &elements {
                for &u in of.unknowns(e as usize).iter().filter(|u| **u != HELD) {
                    let count = &mut marks.count[u as usize];
                    if *count == 0 {
                        found.push(u);
                    }
                    *count += 1;
                }
            }
            piece.elements = elements;
        }
        let is_own = |u: &u32| marks.count[*u as usize] == marks.uses[*u as usize];
        let (own, rim): (Vec<u32>, Vec<u32>) = found.iter().partition(|u| is_own(u));
        piece.seen = rim.iter().map(|u| marks.count[*u as usize]).collect();
        for u in found {
            marks.count[u as usize] = 0;
        }
        piece.own = own.len();
        piece.unknowns = own;
        piece.unknowns.extend(rim);
        self.pieces.push(piece);
        self.pieces.len() - 1
    }

    /// Numbers that the factor holds, and multiplications to get them.
    #[must_use]
    pub fn cost(&self) -> (usize, f64) {
        #[allow(clippy::cast_precision_loss)]
        self.pieces.iter().fold((0, 0.0), |(n, work), p| {
            let (k, all) = (p.own, p.unknowns.len());
            let of = |m: usize| (m as f64).powi(3) / 3.0;
            (n + k * all, work + of(all) - of(all - k))
        })
    }

    fn eliminate(&mut self, of: &dyn Elements) -> Option<()> {
        // What each piece leaves for the one it is a half of.
        let mut left: Vec<Vec<f64>> = (0..self.pieces.len()).map(|_| Vec::new()).collect();
        let mut place = vec![0_usize; self.size];
        let mut matrix = Vec::new();
        for at in 0..self.pieces.len() {
            let (before, rest) = self.pieces.split_at_mut(at);
            let piece = &mut rest[0];
            let (n, own) = (piece.unknowns.len(), piece.own);
            for (i, &u) in piece.unknowns.iter().enumerate() {
                place[u as usize] = i;
            }
            let mut front = vec![0.0; n * n];
            for &e in &piece.elements {
                let unknowns = of.unknowns(e as usize);
                of.matrix(e as usize, &mut matrix);
                for (a, &u) in unknowns.iter().enumerate().filter(|u| *u.1 != HELD) {
                    let column = place[u as usize];
                    for (b, &v) in unknowns.iter().enumerate().filter(|v| *v.1 != HELD) {
                        let row = place[v as usize];
                        if row >= column {
                            front[column * n + row] += matrix[a * unknowns.len() + b];
                        }
                    }
                }
            }
            for h in piece.halves.into_iter().flatten() {
                let half = &before[h];
                let rim = &half.unknowns[half.own..];
                let from = std::mem::take(&mut left[h]);
                for (a, &u) in rim.iter().enumerate() {
                    let i = place[u as usize];
                    for (b, &v) in rim.iter().enumerate().skip(a) {
                        let j = place[v as usize];
                        front[i.min(j) * n + i.max(j)] += from[a * rim.len() + b];
                    }
                }
            }
            eliminate(&mut front, n, own)?;
            let rim = n - own;
            let mut keeps = vec![0.0; rim * rim];
            for a in 0..rim {
                let from = &front[(own + a) * n + own..(own + a + 1) * n];
                keeps[a * rim..(a + 1) * rim].copy_from_slice(from);
            }
            left[at] = keeps;
            #[allow(clippy::cast_possible_truncation)]
            let short = front[..own * n].iter().map(|v| *v as f32);
            piece.lower = short.collect();
        }
        Some(())
    }

    /// Solve for one set of currents, in place.
    pub fn solve(&self, x: &mut [f64]) {
        let mut part = Vec::new();
        for p in &self.pieces {
            let n = p.unknowns.len();
            part.clear();
            part.extend(p.unknowns.iter().map(|u| x[*u as usize]));
            for k in 0..p.own {
                let column = &p.lower[k * n..(k + 1) * n];
                let v = part[k] / f64::from(column[k]);
                part[k] = v;
                for (y, l) in part[k + 1..].iter_mut().zip(&column[k + 1..]) {
                    *y -= f64::from(*l) * v;
                }
            }
            for (u, v) in p.unknowns.iter().zip(&part) {
                x[*u as usize] = *v;
            }
        }
        for p in self.pieces.iter().rev() {
            let n = p.unknowns.len();
            part.clear();
            part.extend(p.unknowns.iter().map(|u| x[*u as usize]));
            for k in (0..p.own).rev() {
                let column = &p.lower[k * n..(k + 1) * n];
                let sum: f64 = part[k + 1..]
                    .iter()
                    .zip(&column[k + 1..])
                    .map(|(a, b)| a * f64::from(*b))
                    .sum();
                part[k] = (part[k] - sum) / f64::from(column[k]);
            }
            for (u, v) in p.unknowns[..p.own].iter().zip(&part) {
                x[*u as usize] = *v;
            }
        }
    }
}

/// Unknowns that are in both parts and nowhere else.
fn shared(of: &dyn Elements, (first, second): (&[u32], &[u32]), marks: &mut Marks) -> usize {
    let each = |part: &[u32]| {
        part.iter()
            .flat_map(|&e| {
                of.unknowns(e as usize)
                    .iter()
                    .copied()
                    .filter(|u| *u != HELD)
            })
            .collect::<Vec<u32>>()
    };
    let (a, b) = (each(first), each(second));
    for &u in &a {
        marks.count[u as usize] = 1;
    }
    let mut both = 0;
    for &u in &b {
        if marks.count[u as usize] == 1 {
            marks.count[u as usize] = 2;
            both += 1;
        }
    }
    for u in a {
        marks.count[u as usize] = 0;
    }
    both
}

/// The first `own` columns of a symmetric matrix of `n`, whose lower half is stored by column.
fn eliminate(m: &mut [f64], n: usize, own: usize) -> Option<()> {
    let mut packed = Vec::new();
    for from in (0..own).step_by(BLOCK) {
        let to = (from + BLOCK).min(own);
        for k in from..to {
            let (before, rest) = m.split_at_mut(k * n);
            let column = &mut rest[k..n];
            for j in from..k {
                let other = &before[j * n + k..(j + 1) * n];
                let by = other[0];
                for (c, o) in column.iter_mut().zip(other) {
                    *c -= by * o;
                }
            }
            if column[0].is_nan() || column[0] <= 0.0 {
                return None;
            }
            let scale = 1.0 / column[0].sqrt();
            for c in column.iter_mut() {
                *c *= scale;
            }
        }
        let (done, rest) = m.split_at_mut(to * n);
        subtract(&done[from * n..], rest, n, to, to - from, &mut packed);
    }
    Some(())
}

/// Rows and columns that one step of the innermost loop works on.
const TALL: usize = 8;
const WIDE: usize = 4;
/// Matrices smaller than this are not worth a second thread.
const WORTH_THREADS: usize = 700;

type Tile = [[f64; TALL]; WIDE];

/// `rest -= done · doneᵀ` for the rows and columns from `to` on, lower half.
fn subtract(
    done: &[f64],
    rest: &mut [f64],
    n: usize,
    to: usize,
    depth: usize,
    packed: &mut Vec<f64>,
) {
    let left = n - to;
    let strips = left.div_ceil(TALL);
    packed.clear();
    packed.resize(strips * TALL * depth, 0.0);
    for s in 0..strips {
        let rows = to + s * TALL..(to + (s + 1) * TALL).min(n);
        for d in 0..depth {
            let from = &done[d * n + rows.start..d * n + rows.end];
            packed[(s * depth + d) * TALL..][..from.len()].copy_from_slice(from);
        }
    }
    let threads = if left < WORTH_THREADS {
        1
    } else {
        std::thread::available_parallelism().map_or(1, |n| n.get().min(4))
    };
    // Columns get shorter to the right, so each thread takes many narrow sets.
    let set = if threads == 1 {
        left.max(1)
    } else {
        (left / (threads * 8)).next_multiple_of(WIDE).max(WIDE)
    };
    let sets = std::sync::Mutex::new(rest[..left * n].chunks_mut(set * n).enumerate());
    let work = || loop {
        let Ok(next) = sets.lock().map(|mut s| s.next()) else {
            return;
        };
        let Some((k, columns)) = next else { return };
        subtract_from(columns, k * set, packed, n, to, depth);
    };
    if threads == 1 {
        work();
    } else {
        std::thread::scope(|scope| {
            for _ in 1..threads {
                scope.spawn(work);
            }
            work();
        });
    }
}

/// The columns from `first` on, counted from `to`.
fn subtract_from(
    columns: &mut [f64],
    first: usize,
    packed: &[f64],
    n: usize,
    to: usize,
    depth: usize,
) {
    let strips = (n - to).div_ceil(TALL);
    let count = columns.len() / n;
    for column in (0..count).step_by(WIDE) {
        let wide = WIDE.min(count - column);
        // Of the packed rows, the ones that are these columns.
        let mut across = [[0.0; WIDE]; BLOCK];
        for w in 0..wide {
            let (strip, row) = ((first + column + w) / TALL, (first + column + w) % TALL);
            for (d, a) in across.iter_mut().enumerate().take(depth) {
                a[w] = packed[(strip * depth + d) * TALL + row];
            }
        }
        for s in (first + column) / TALL..strips {
            let tile = &packed[s * depth * TALL..(s + 1) * depth * TALL];
            let sums = tile_times(tile, &across[..depth]);
            let start = to + s * TALL;
            let rows = TALL.min(n - start);
            for (w, sum) in sums.iter().enumerate().take(wide) {
                let at = (column + w) * n + start;
                for (r, v) in columns[at..at + rows].iter_mut().zip(sum) {
                    *r -= v;
                }
            }
        }
    }
}

#[inline]
fn tile_times(tile: &[f64], across: &[[f64; WIDE]]) -> Tile {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            // SAFETY: the processor was just asked for both.
            #[allow(unsafe_code)]
            return unsafe { tile_times_avx2(tile, across) };
        }
        tile_sum(tile, across, |s, r, by| s + r * by)
    }
    #[cfg(not(target_arch = "x86_64"))]
    tile_sum(tile, across, |s, r, by| r.mul_add(by, s))
}

/// The same loop, compiled for processors that multiply and add four numbers at once.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
#[allow(unsafe_code)]
unsafe fn tile_times_avx2(tile: &[f64], across: &[[f64; WIDE]]) -> Tile {
    tile_sum(tile, across, |s, r, by| r.mul_add(by, s))
}

#[allow(clippy::inline_always)] // or it is not compiled for the instructions of its caller
#[inline(always)]
fn tile_sum(tile: &[f64], across: &[[f64; WIDE]], add: impl Fn(f64, f64, f64) -> f64) -> Tile {
    let mut sums = [[0.0_f64; TALL]; WIDE];
    for (rows, a) in tile.chunks_exact(TALL).zip(across) {
        for (sum, by) in sums.iter_mut().zip(a) {
            for (s, r) in sum.iter_mut().zip(rows) {
                *s = add(*s, *r, *by);
            }
        }
    }
    sums
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Springs between neighbours in a box of points, each with a small one to the wall.
    struct Springs {
        side: usize,
        ends: Vec<[u32; 2]>,
    }

    impl Springs {
        fn new(side: usize) -> Self {
            let id =
                |x: usize, y: usize, z: usize| u32::try_from((z * side + y) * side + x).unwrap();
            let mut ends = Vec::new();
            for z in 0..side {
                for y in 0..side {
                    for x in 0..side {
                        let here = id(x, y, z);
                        for (a, b, c) in [(1, 0, 0), (0, 1, 0), (0, 0, 1)] {
                            if x + a < side && y + b < side && z + c < side {
                                ends.push([here, id(x + a, y + b, z + c)]);
                            }
                        }
                    }
                }
            }
            Self { side, ends }
        }
    }

    impl Elements for Springs {
        fn count(&self) -> usize {
            self.ends.len()
        }
        fn middle(&self, e: usize) -> [f64; 3] {
            let at = |u: u32| {
                let (u, s) = (u as usize, self.side);
                [u % s, u / s % s, u / s / s].map(|v| f64::from(u32::try_from(v).unwrap()))
            };
            let (a, b) = (at(self.ends[e][0]), at(self.ends[e][1]));
            [0, 1, 2].map(|k| (a[k] + b[k]) / 2.0)
        }
        fn unknowns(&self, e: usize) -> &[u32] {
            &self.ends[e]
        }
        fn matrix(&self, _: usize, out: &mut Vec<f64>) {
            *out = vec![1.1, -1.0, -1.0, 1.1];
        }
    }

    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn what_goes_in_comes_out() {
        let springs = Springs::new(17);
        let size = 17 * 17 * 17;
        let factor = Factor::new(&springs, size).unwrap();
        let x: Vec<f64> = (0..size).map(|k| (k as f64 * 0.7).sin()).collect();
        let mut b = vec![0.0; size];
        for e in &springs.ends {
            let [i, j] = e.map(|u| u as usize);
            b[i] += 1.1 * x[i] - x[j];
            b[j] += 1.1 * x[j] - x[i];
        }
        factor.solve(&mut b);
        for (got, want) in b.iter().zip(&x) {
            assert!((got - want).abs() < 1e-4, "{got} {want}");
        }
    }
}
