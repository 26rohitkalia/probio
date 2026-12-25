//! What every cell of every sheet does to every other, by Fourier transform.
//!
//! On a uniform grid the coupling between two cells only depends on how far apart they are, so
//! adding it all up is a convolution: `n log n` work where a matrix would take `n²`.

use std::sync::Arc;

use rustfft::{Fft, FftPlanner};

use crate::{threads, Complex64};

const ZERO: Complex64 = Complex64::new(0.0, 0.0);

/// The next size a Fourier transform is quick at: only factors 2, 3 and 5.
fn quick_size(least: usize) -> usize {
    (least..=2 * least)
        .find(|&n| {
            let mut n = n;
            for f in [2, 3, 5] {
                while n % f == 0 {
                    n /= f;
                }
            }
            n == 1
        })
        .unwrap_or(least)
}

/// Couplings between sheets of `nx × ny` cells.
pub struct Convolution {
    nx: usize,
    ny: usize,
    mx: usize,
    my: usize,
    sheets: usize,
    /// Which spectrum couples sheet `a` to sheet `b`, at `a * sheets + b`.
    which: Vec<usize>,
    /// Transformed kernels, a quarter of each: the rest mirrors it. By `kx`, then `ky`.
    spectra: Vec<Vec<f64>>,
    forward: [Arc<dyn Fft<f64>>; 2],
    back: [Arc<dyn Fft<f64>>; 2],
}

impl std::fmt::Debug for Convolution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Convolution({}x{}x{})", self.nx, self.ny, self.sheets)
    }
}

impl Convolution {
    /// `which(a, b)` names the kernel between two sheets, and `kernel(name, i, j)` is its value for
    /// cells `i` columns and `j` rows apart, the same in all four directions.
    pub fn new(
        (nx, ny): (usize, usize),
        sheets: usize,
        which: Vec<usize>,
        kernels: usize,
        kernel: &(dyn Fn(usize, usize, usize) -> f64 + Sync),
    ) -> Self {
        assert_eq!(which.len(), sheets * sheets);
        let (mx, my) = (quick_size(2 * nx - 1), quick_size(2 * ny - 1));
        let mut planner = FftPlanner::new();
        let forward = [mx, my].map(|m| planner.plan_fft_forward(m));
        let back = [mx, my].map(|m| planner.plan_fft_inverse(m));
        let spectrum = |name: usize| {
            // Real and even in both directions, so its transform is too.
            let mut lines = vec![ZERO; mx * ny];
            for (j, line) in lines.chunks_exact_mut(mx).enumerate() {
                for i in 0..nx {
                    let v = Complex64::new(kernel(name, i, j), 0.0);
                    line[i] = v;
                    if i > 0 {
                        line[mx - i] = v;
                    }
                }
            }
            forward[0].process(&mut lines);
            let half = my / 2 + 1;
            let mut out = vec![0.0; (mx / 2 + 1) * half];
            let mut column = vec![ZERO; my];
            for (kx, out) in out.chunks_exact_mut(half).enumerate() {
                column.fill(ZERO);
                for j in 0..ny {
                    column[j] = lines[j * mx + kx];
                    if j > 0 {
                        column[my - j] = column[j];
                    }
                }
                forward[1].process(&mut column);
                for (o, c) in out.iter_mut().zip(&column) {
                    *o = c.re / (mx * my) as f64;
                }
            }
            out
        };
        let mut spectra: Vec<Vec<f64>> = Vec::with_capacity(kernels);
        let names: Vec<usize> = (0..kernels).collect();
        for some in names.chunks(threads()) {
            std::thread::scope(|s| {
                let spectrum = &spectrum;
                let running: Vec<_> = some.iter().map(|&n| s.spawn(move || spectrum(n))).collect();
                for r in running {
                    spectra.push(r.join().unwrap_or_else(|p| std::panic::resume_unwind(p)));
                }
            });
        }
        Self {
            nx,
            ny,
            mx,
            my,
            sheets,
            which,
            spectra,
            forward,
            back,
        }
    }

    /// Values on all sheets, by sheet, row and column, are replaced with what they add up to at
    /// every cell.
    pub fn apply(&self, values: &mut [Complex64]) {
        let (nx, ny, mx, my, sheets) = (self.nx, self.ny, self.mx, self.my, self.sheets);
        assert_eq!(values.len(), nx * ny * sheets);
        if sheets == 0 {
            return;
        }
        let workers = threads();
        let share = |of: usize| of.div_ceil(workers).max(1);

        // Along the rows, a sheet at a time.
        let mut rows = vec![ZERO; mx * ny * sheets];
        std::thread::scope(|s| {
            let size = share(ny * sheets);
            for (rows, values) in rows.chunks_mut(size * mx).zip(values.chunks(size * nx)) {
                s.spawn(move || {
                    let mut scratch = vec![ZERO; self.forward[0].get_inplace_scratch_len()];
                    for (row, v) in rows.chunks_exact_mut(mx).zip(values.chunks_exact(nx)) {
                        if v.iter().any(|c| *c != ZERO) {
                            row[..nx].copy_from_slice(v);
                            self.forward[0].process_with_scratch(row, &mut scratch);
                        }
                    }
                });
            }
        });

        // Down the columns, all sheets together, and back up.
        let mut columns = vec![ZERO; mx * ny * sheets];
        let half = my / 2 + 1;
        std::thread::scope(|s| {
            let size = share(mx);
            let rows = &rows;
            for (part, columns) in columns.chunks_mut(size * ny * sheets).enumerate() {
                s.spawn(move || {
                    let mut scratch = vec![
                        ZERO;
                        self.forward[1]
                            .get_inplace_scratch_len()
                            .max(self.back[1].get_inplace_scratch_len())
                    ];
                    let mut from = vec![ZERO; my * sheets];
                    let mut to = vec![ZERO; my];
                    for (k, out) in columns.chunks_exact_mut(ny * sheets).enumerate() {
                        let kx = part * size + k;
                        from.fill(ZERO);
                        for a in 0..sheets {
                            for j in 0..ny {
                                from[a * my + j] = rows[(a * ny + j) * mx + kx];
                            }
                        }
                        self.forward[1].process_with_scratch(&mut from, &mut scratch);
                        let line = kx.min(mx - kx) * half;
                        for (b, out) in out.chunks_exact_mut(ny).enumerate() {
                            to.fill(ZERO);
                            for (a, from) in from.chunks_exact(my).enumerate() {
                                let h =
                                    &self.spectra[self.which[a * sheets + b]][line..line + half];
                                for (ky, f) in from.iter().enumerate() {
                                    to[ky] += f * h[ky.min(my - ky)];
                                }
                            }
                            self.back[1].process_with_scratch(&mut to, &mut scratch);
                            out.copy_from_slice(&to[..ny]);
                        }
                    }
                });
            }
        });

        // Along the rows, back.
        std::thread::scope(|s| {
            let size = share(ny * sheets);
            let columns = &columns;
            for (part, (rows, values)) in rows
                .chunks_mut(size * mx)
                .zip(values.chunks_mut(size * nx))
                .enumerate()
            {
                s.spawn(move || {
                    let mut scratch = vec![ZERO; self.back[0].get_inplace_scratch_len()];
                    for (k, (row, v)) in rows
                        .chunks_exact_mut(mx)
                        .zip(values.chunks_exact_mut(nx))
                        .enumerate()
                    {
                        let line = part * size + k;
                        for (kx, r) in row.iter_mut().enumerate() {
                            *r = columns[kx * ny * sheets + line];
                        }
                        self.back[0].process_with_scratch(row, &mut scratch);
                        v.copy_from_slice(&row[..nx]);
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agrees_with_adding_it_up() {
        let (nx, ny, sheets) = (7, 11, 3);
        let z = [0.0_f64, 0.3, 1.1];
        let which: Vec<usize> = (0..9).collect();
        let kernel = |k: usize, i: usize, j: usize| {
            1.0 / (0.5 + (i * i + 2 * j * j) as f64 + (z[k / 3] - z[k % 3]).powi(2))
        };
        let c = Convolution::new((nx, ny), sheets, which, 9, &kernel);
        let from: Vec<Complex64> = (0..nx * ny * sheets)
            .map(|n| Complex64::new(((n * 37) % 19) as f64 - 9.0, ((n * 53) % 23) as f64))
            .collect();
        let mut got = from.clone();
        c.apply(&mut got);
        for (n, g) in got.iter().enumerate() {
            let place = |n: usize| (n / (nx * ny), n / nx % ny, n % nx);
            let (b, y, x) = place(n);
            let want: Complex64 = from
                .iter()
                .enumerate()
                .map(|(m, v)| {
                    let (a, q, p) = place(m);
                    v * kernel(a * 3 + b, p.abs_diff(x), q.abs_diff(y))
                })
                .sum();
            assert!((g - want).norm() < 1e-9, "{g} {want}");
        }
    }
}
