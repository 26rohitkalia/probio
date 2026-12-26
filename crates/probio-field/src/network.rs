//! Voltages in a network of resistors.
//!
//! The network is factored once (`LDLᵀ`), in an order that splits it in halves again and again, so
//! that little is added to it. After that, each set of currents takes milliseconds, which matters
//! because the board stays the same while the circuit is tuned.

use crate::{Complex64, Point};

const NONE: usize = usize::MAX;
/// Groups of nodes this small are not split any further.
const SMALL: usize = 48;

#[derive(Debug)]
struct Links {
    /// Neighbours of node `n` are at `start[n]..start[n + 1]`.
    start: Vec<usize>,
    to: Vec<usize>,
    siemens: Vec<f64>,
}

impl Links {
    fn new(size: usize, edges: &[(usize, usize, f64)]) -> Self {
        let mut rows: Vec<(usize, usize, f64)> = edges
            .iter()
            .filter(|(a, b, _)| a != b)
            .flat_map(|&(a, b, g)| [(a, b, g), (b, a, g)])
            .collect();
        rows.sort_unstable_by_key(|&(a, b, _)| (a, b));
        rows.dedup_by(|next, kept| {
            let same = (next.0, next.1) == (kept.0, kept.1);
            if same {
                kept.2 += next.2;
            }
            same
        });
        let mut start = vec![0; size + 1];
        for &(a, _, _) in &rows {
            start[a + 1] += 1;
        }
        for n in 0..size {
            start[n + 1] += start[n];
        }
        Self {
            start,
            to: rows.iter().map(|r| r.1).collect(),
            siemens: rows.iter().map(|r| r.2).collect(),
        }
    }

    fn near(&self, n: usize) -> &[usize] {
        &self.to[self.start[n]..self.start[n + 1]]
    }
}

/// Nodes in the order to eliminate them. The board is cut in two across its longer side, again and
/// again; both halves come before the nodes along the cut, which are all that join them.
fn elimination_order(links: &Links, at: &[Point]) -> Vec<usize> {
    // Filled from the back, since the nodes along a cut are known before the halves are ordered.
    let mut back = Vec::with_capacity(at.len());
    let mut side = vec![0_usize; at.len()];
    let mut groups: Vec<Vec<usize>> = vec![(0..at.len()).collect()];
    let mut count = 0;
    while let Some(mut nodes) = groups.pop() {
        if nodes.len() <= SMALL {
            back.extend(nodes);
            continue;
        }
        let extent = |k: usize| {
            let (low, high) = nodes
                .iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), &n| {
                    (l.min(at[n][k]), h.max(at[n][k]))
                });
            high - low
        };
        let k = usize::from(extent(1) > extent(0));
        let middle = nodes.len() / 2;
        nodes.select_nth_unstable_by(middle, |&a, &b| {
            at[a][k].total_cmp(&at[b][k]).then(a.cmp(&b))
        });
        let second = nodes.split_off(middle);
        for (part, number) in [(&nodes, count + 1), (&second, count + 2)] {
            for &n in part {
                side[n] = number;
            }
        }
        let beside = |part: &[usize], other: usize| {
            part.iter()
                .filter(|&&n| links.near(n).iter().any(|&m| side[m] == other))
                .count()
        };
        // Take the cut from the side where it is shorter.
        let (from, other, mut whole) = if beside(&nodes, count + 2) <= beside(&second, count + 1) {
            (nodes, count + 2, second)
        } else {
            (second, count + 1, nodes)
        };
        let (cut, rest): (Vec<usize>, Vec<usize>) = from
            .into_iter()
            .partition(|&n| links.near(n).iter().any(|&m| side[m] == other));
        for &n in &cut {
            side[n] = 0;
        }
        back.extend(cut);
        count += 2;
        groups.push(rest);
        groups.push(std::mem::take(&mut whole));
    }
    back.reverse();
    back
}

/// A factored network, ready for any currents.
#[derive(Debug)]
pub struct Network {
    /// Number of the separate piece of metal each node is in.
    island: Vec<usize>,
    /// Position of each node in the factor. The first node of an island has none: it is held at 0 V.
    place: Vec<usize>,
    pivots: Vec<f64>,
    /// Column `j` of the factor is at `start[j]..start[j + 1]`.
    start: Vec<usize>,
    rows: Vec<u32>,
    values: Vec<f64>,
}

impl Network {
    /// `at` is where on the board each node is.
    #[must_use]
    pub fn new(at: &[Point], edges: &[(usize, usize, f64)]) -> Self {
        let size = at.len();
        let links = Links::new(size, edges);
        let mut island = vec![NONE; size];
        let mut held = vec![false; size];
        let mut islands = 0;
        let mut stack = Vec::new();
        for n in 0..size {
            if island[n] != NONE {
                continue;
            }
            held[n] = true;
            island[n] = islands;
            stack.push(n);
            while let Some(a) = stack.pop() {
                for &b in links.near(a) {
                    if island[b] == NONE {
                        island[b] = islands;
                        stack.push(b);
                    }
                }
            }
            islands += 1;
        }
        Self::factor(at, &links, &held, island, None)
    }

    /// A network in which every node has some way to ground, given as the matrix of its equations:
    /// symmetric, with what is on the diagonal and `(row, column, value)` once for each pair.
    #[must_use]
    pub fn grounded(at: &[Point], diagonal: &[f64], pairs: &[(usize, usize, f64)]) -> Self {
        let edges: Vec<(usize, usize, f64)> = pairs.iter().map(|&(a, b, v)| (a, b, -v)).collect();
        let links = Links::new(at.len(), &edges);
        let held = vec![false; at.len()];
        Self::factor(at, &links, &held, vec![0; at.len()], Some(diagonal))
    }

    fn factor(
        at: &[Point],
        links: &Links,
        held: &[bool],
        island: Vec<usize>,
        diagonal: Option<&[f64]>,
    ) -> Self {
        let size = at.len();
        let order: Vec<usize> = elimination_order(links, at)
            .into_iter()
            .filter(|&n| !held[n])
            .collect();
        let mut place = vec![NONE; size];
        for (i, &n) in order.iter().enumerate() {
            place[n] = i;
        }

        // Row by row, as in T. Davis's LDL. First how long each column gets, then its numbers.
        let count = order.len();
        let mut parent = vec![NONE; count];
        let mut flag = vec![NONE; count];
        let mut start = vec![0; count + 1];
        for (k, &n) in order.iter().enumerate() {
            flag[k] = k;
            for &m in links.near(n) {
                let mut i = place[m];
                while i < k && flag[i] != k {
                    if parent[i] == NONE {
                        parent[i] = k;
                    }
                    start[i + 1] += 1;
                    flag[i] = k;
                    i = parent[i];
                }
            }
        }
        for j in 0..count {
            start[j + 1] += start[j];
        }
        let mut rows = vec![0_u32; start[count]];
        let mut values = vec![0.0; start[count]];
        let mut end = start[..count].to_vec();
        let mut pivots = vec![0.0; count];
        let mut row = vec![0.0; count];
        let mut pattern = vec![0; count];
        flag.fill(NONE);
        for (k, &n) in order.iter().enumerate() {
            let mut top = count;
            flag[k] = k;
            let mut path = Vec::new();
            if let Some(d) = diagonal {
                pivots[k] = d[n];
            }
            for at in links.start[n]..links.start[n + 1] {
                if diagonal.is_none() {
                    pivots[k] += links.siemens[at];
                }
                let mut i = place[links.to[at]];
                if i >= k {
                    continue;
                }
                row[i] -= links.siemens[at];
                while flag[i] != k {
                    path.push(i);
                    flag[i] = k;
                    i = parent[i];
                }
                while let Some(i) = path.pop() {
                    top -= 1;
                    pattern[top] = i;
                }
            }
            for &i in &pattern[top..] {
                let y = std::mem::take(&mut row[i]);
                for at in start[i]..end[i] {
                    row[rows[at] as usize] -= values[at] * y;
                }
                let l = y / pivots[i];
                pivots[k] -= l * y;
                rows[end[i]] = u32::try_from(k).unwrap_or(u32::MAX);
                values[end[i]] = l;
                end[i] += 1;
            }
        }
        Self {
            island,
            place,
            pivots,
            start,
            rows,
            values,
        }
    }

    #[must_use]
    pub fn size(&self) -> usize {
        self.place.len()
    }

    /// Number of the separate piece of metal a node is in.
    #[must_use]
    pub fn island(&self, node: usize) -> usize {
        self.island[node]
    }

    /// Voltages for currents that add up to nothing in every piece of metal, each relative to one
    /// node of its piece. The two halves of the numbers are two problems, solved in one pass.
    #[must_use]
    pub fn solve_pair(&self, inject: &[Complex64]) -> Vec<Complex64> {
        let mut x = vec![Complex64::new(0.0, 0.0); self.pivots.len()];
        for (&i, &amps) in self.place.iter().zip(inject) {
            if i != NONE {
                x[i] = amps;
            }
        }
        for j in 0..x.len() {
            let xj = x[j];
            let column = self.start[j]..self.start[j + 1];
            for (&row, &l) in self.rows[column.clone()].iter().zip(&self.values[column]) {
                x[row as usize] -= xj * l;
            }
        }
        for j in (0..x.len()).rev() {
            let mut xj = x[j] / self.pivots[j];
            let column = self.start[j]..self.start[j + 1];
            for (&row, &l) in self.rows[column.clone()].iter().zip(&self.values[column]) {
                xj -= x[row as usize] * l;
            }
            x[j] = xj;
        }
        let zero = Complex64::new(0.0, 0.0);
        self.place
            .iter()
            .map(|&i| if i == NONE { zero } else { x[i] })
            .collect()
    }

    fn substitute(&self, x: &mut [f64]) {
        let column = |j: usize| self.start[j]..self.start[j + 1];
        for j in 0..x.len() {
            let xj = x[j];
            for at in column(j) {
                x[self.rows[at] as usize] -= self.values[at] * xj;
            }
        }
        for j in (0..x.len()).rev() {
            let mut xj = x[j] / self.pivots[j];
            for at in column(j) {
                xj -= self.values[at] * x[self.rows[at] as usize];
            }
            x[j] = xj;
        }
    }

    /// Voltages relative to `ground`, which takes up what the currents put in don't add up to.
    /// None for nodes that nothing joins to it.
    #[must_use]
    pub fn solve(&self, inject: &[f64], ground: usize) -> Vec<Option<f64>> {
        let here = |n: usize| self.island[n] == self.island[ground];
        let mut x = vec![0.0; self.pivots.len()];
        let mut sum = 0.0;
        for (n, &amps) in inject.iter().enumerate().filter(|(n, _)| here(*n)) {
            sum += amps;
            if self.place[n] != NONE {
                x[self.place[n]] = amps;
            }
        }
        if self.place[ground] != NONE {
            x[self.place[ground]] -= sum;
        }
        self.substitute(&mut x);
        let volts = |n: usize| match self.place[n] {
            NONE => 0.0,
            i => x[i],
        };
        let zero = volts(ground);
        (0..self.size())
            .map(|n| here(n).then(|| volts(n) - zero))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lattice_obeys_kirchhoff_at_every_node() {
        const W: usize = 60;
        let mut edges = Vec::new();
        for y in 0..W {
            for x in 0..W {
                let g = 1.0 + f64::from(u32::try_from((x * 7 + y * 13) % 11).unwrap());
                if x + 1 < W {
                    edges.push((y * W + x, y * W + x + 1, g));
                }
                if y + 1 < W {
                    edges.push((y * W + x, y * W + x + W, g * 100.0));
                }
            }
        }
        // One node on its own.
        let at: Vec<Point> = (0..=W * W)
            .map(|n| [n % W, n / W].map(|v| f64::from(u32::try_from(v).unwrap())))
            .collect();
        let network = Network::new(&at, &edges);
        let mut inject = vec![0.0; W * W + 1];
        inject[5] = 2.0;
        inject[W * W - 9] = -0.5;
        let ground = W * 30 + 30;
        let volts = network.solve(&inject, ground);
        assert_eq!(volts[W * W], None);
        assert_eq!(volts[ground], Some(0.0));
        let mut left = inject;
        left[ground] -= 1.5;
        for (a, b, g) in edges {
            let amps = (volts[a].unwrap() - volts[b].unwrap()) * g;
            left[a] -= amps;
            left[b] += amps;
        }
        assert!(left.iter().all(|i| i.abs() < 1e-9));
    }
}
