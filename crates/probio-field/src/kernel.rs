//! Mean inverse distances between the pieces copper is cut into.
//!
//! Everything about partial inductances and capacitances of flat conductors comes down to the
//! average of `1/r` between two pieces.

use crate::Point;

/// A function whose second derivatives in both `x` and `y` are `1/r` (Hoer and Love 1965, Ruehli 1973).
fn fourth_integral(x: f64, y: f64, z: f64) -> f64 {
    let r = (x * x + y * y + z * z).sqrt();
    // `u·ln(u + r)`, less a part linear in `u`, which the differences take out.
    let log = |u: f64, others: f64| {
        if others <= 0.0 {
            0.0
        } else {
            u * (u / others.sqrt()).asinh()
        }
    };
    let angle = if z.abs() < 1e-12 || r <= 0.0 {
        0.0
    } else {
        x * y * z * (x * y / (z * r)).atan()
    };
    (y * y - z * z) / 2.0 * log(x, y * y + z * z) + (x * x - z * z) / 2.0 * log(y, x * x + z * z)
        - (x * x + y * y - 2.0 * z * z) * r / 6.0
        - angle
}

/// Average of `1/r` between two flat rectangles of the same size, `long` in x and `wide` in y,
/// whose middles are `(x, y, z)` apart.
#[must_use]
pub fn mean_inverse(x: f64, y: f64, z: f64, long: f64, wide: f64) -> f64 {
    let r2 = x * x + y * y + z * z;
    let size = long.max(wide);
    if r2 > (14.0 * size).powi(2) {
        // Far away the exact form loses its digits. A point and the first correction do better.
        let r = r2.sqrt();
        let bend = |a: f64| (3.0 * a * a - r2) / (r2 * r2 * r);
        return 1.0 / r + (long * long * bend(x) + wide * wide * bend(y)) / 12.0;
    }
    let mut sum = 0.0;
    for (i, a) in [(-1.0, 1.0), (0.0, -2.0), (1.0, 1.0)] {
        for (j, b) in [(-1.0, 1.0), (0.0, -2.0), (1.0, 1.0)] {
            sum += a * b * fourth_integral(x + i * long, y + j * wide, z);
        }
    }
    sum / (long * wide).powi(2)
}

/// The same for two rectangles of any sizes, each `[in x, in y]`.
#[must_use]
pub fn mean_inverse_of_two(x: f64, y: f64, z: f64, a: Point, b: Point) -> f64 {
    let steps = |k: usize| {
        let (sum, less) = ((a[k] + b[k]) / 2.0, (a[k] - b[k]) / 2.0);
        [(sum, 1.0), (-sum, 1.0), (less, -1.0), (-less, -1.0)]
    };
    let mut total = 0.0;
    for (dx, i) in steps(0) {
        for (dy, j) in steps(1) {
            total += i * j * fourth_integral(x + dx, y + dy, z);
        }
    }
    total / (a[0] * b[0] * a[1] * b[1])
}

/// `∬ dz dz' / r` between two parallel lines from `a.0` to `a.1` and `b.0` to `b.1`, `apart` from
/// each other sideways.
#[must_use]
pub fn between_lines(a: (f64, f64), b: (f64, f64), apart: f64) -> f64 {
    let g = |u: f64| u * (u / apart).asinh() - u.hypot(apart);
    g(a.1 - b.0) - g(a.0 - b.0) - g(a.1 - b.1) + g(a.0 - b.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same average, summed over tiles of two sizes and carried on to tiles of no size.
    fn summed(x: f64, y: f64, z: f64, long: f64, wide: f64) -> f64 {
        let [coarse, fine] = [10, 20].map(|n| tiled(n, x, y, z, long, wide));
        fine + (fine - coarse) / 3.0
    }

    fn tiled(n: i32, x: f64, y: f64, z: f64, long: f64, wide: f64) -> f64 {
        let at = |k: i32, size: f64| (f64::from(k) + 0.5) / f64::from(n) * size;
        let mut sum = 0.0;
        for i in 0..n {
            for j in 0..n {
                for k in 0..n {
                    for l in 0..n {
                        let dx = x + at(i, long) - at(k, long);
                        let dy = y + at(j, wide) - at(l, wide);
                        sum += 1.0 / (dx * dx + dy * dy + z * z).sqrt();
                    }
                }
            }
        }
        sum / f64::from(n).powi(4)
    }

    #[test]
    fn rectangles_agree_with_summing_over_tiles() {
        for (x, y, z, long, wide) in [
            (0.0, 0.0, 0.7, 1.0, 1.0),
            (3.0, 0.0, 0.2, 1.0, 1.0),
            (2.0, 5.0, 0.0, 1.0, 0.3),
            (0.0, 2.0, 1.5, 0.4, 1.0),
            (12.0, 7.0, 1.0, 1.0, 1.0),
        ] {
            let (got, want) = (
                mean_inverse(x, y, z, long, wide),
                summed(x, y, z, long, wide),
            );
            assert!((got / want - 1.0).abs() < 1e-5, "{x} {y} {z}: {got} {want}");
        }
    }

    #[test]
    fn a_square_with_itself() {
        // 4·ln(1 + √2) + 4/3·(1 − √2), a textbook integral.
        let want = 4.0 * (1.0 + 2.0_f64.sqrt()).ln() + 4.0 / 3.0 * (1.0 - 2.0_f64.sqrt());
        assert!((mean_inverse(0.0, 0.0, 0.0, 1.0, 1.0) - want).abs() < 1e-12);
        assert!((mean_inverse(0.0, 0.0, 0.0, 0.2, 0.2) - want / 0.2).abs() < 1e-11);
    }

    #[test]
    fn a_wide_one_is_the_mean_of_its_halves() {
        let whole = mean_inverse_of_two(1.0, 0.4, 0.2, [1.0, 0.8], [1.0, 0.5]);
        let half = |y: f64| mean_inverse_of_two(1.0, y, 0.2, [1.0, 0.4], [1.0, 0.5]);
        assert!((whole - (half(0.2) + half(0.6)) / 2.0).abs() < 1e-10);
        let alike = mean_inverse_of_two(1.0, 0.4, 0.2, [1.0, 0.8], [1.0, 0.8]);
        assert!((alike - mean_inverse(1.0, 0.4, 0.2, 1.0, 0.8)).abs() < 1e-10);
    }

    #[test]
    fn near_and_far_forms_meet() {
        for (x, y, z) in [(13.99, 0.0, 0.1), (9.9, 9.89, 0.0), (1.0, 13.9, 0.8)] {
            let near = mean_inverse(x, y, z, 1.0, 1.0);
            let k = 14.02 / (x * x + y * y + z * z).sqrt();
            let far = mean_inverse(x * k, y * k, z * k, 1.0, 1.0) * k;
            assert!((near / far - 1.0).abs() < 2e-5, "{near} {far}");
        }
    }

    #[test]
    fn lines_agree_with_the_textbook() {
        // Two wires of 10 mm, 1 mm apart (Grover).
        let (l, d) = (10.0_f64, 1.0_f64);
        let want = 2.0 * l * ((l / d).asinh() - (1.0 + (d / l).powi(2)).sqrt() + d / l);
        assert!((between_lines((0.0, l), (0.0, l), d) - want).abs() < 1e-9);
        // Cut in two, the parts add up.
        let sum: f64 = [(0.0, 4.0), (4.0, 10.0)]
            .iter()
            .map(|&a| between_lines(a, (0.0, l), d))
            .sum();
        assert!((sum - want).abs() < 1e-9);
    }
}
