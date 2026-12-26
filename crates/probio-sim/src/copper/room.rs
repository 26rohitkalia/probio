//! How wide a track has to be, and how wide it can get before it comes too close to something.

use std::path::Path;

use std::cell::Cell;

use probio_kicad::layout::{distance, BoardLayout, Point, Track};

/// What KiCad starts a new project with.
pub const USUAL_CLEARANCE_MM: f64 = 0.2;
/// Widths are given in steps of 0.05 mm.
const STEPS_PER_MM: f64 = 20.0;

/// The distance that the `.kicad_pro` beside a board asks for between nets.
#[must_use]
pub fn clearance_beside(board: &Path) -> f64 {
    let read = || -> Option<f64> {
        let text = std::fs::read_to_string(board.with_extension("kicad_pro")).ok()?;
        let project: serde_json::Value = serde_json::from_str(&text).ok()?;
        let least = project["board"]["design_settings"]["rules"]["min_clearance"].as_f64();
        let usual = project["net_settings"]["classes"]
            .as_array()
            .and_then(|c| c.iter().find(|c| c["name"] == "Default"))
            .and_then(|c| c["clearance"].as_f64());
        let known = least.into_iter().chain(usual);
        known.fold(None, |a: Option<f64>, b| Some(a.map_or(b, |a| a.max(b))))
    };
    read().filter(|mm| *mm > 0.0).unwrap_or(USUAL_CLEARANCE_MM)
}

/// The least width of a track that the project of a board allows, if it says.
#[must_use]
pub fn narrowest_beside(board: &Path) -> Option<f64> {
    rule_beside(board, "min_track_width")
}

/// The width of a cut-out that KiCad counts for creepage, if the project of a board says.
#[must_use]
pub fn groove_beside(board: &Path) -> Option<f64> {
    rule_beside(board, "min_groove_width")
}

fn rule_beside(board: &Path, name: &str) -> Option<f64> {
    let text = std::fs::read_to_string(board.with_extension("kicad_pro")).ok()?;
    let project: serde_json::Value = serde_json::from_str(&text).ok()?;
    let least = project["board"]["design_settings"]["rules"][name].as_f64();
    least.filter(|mm| *mm > 0.0)
}

/// The narrowest width, in steps of 0.05 mm, that keeps the warming of a track that is alone on its
/// board within `limit_c`. See [`super::warming_c`].
#[must_use]
pub fn width_for(amps: f64, limit_c: f64, thickness_mm: f64) -> f64 {
    let width = (super::warming_c(amps, 1.0, thickness_mm) / limit_c).powf(1.0 / 1.15);
    (width * STEPS_PER_MM - 1e-9).ceil().max(1.0) / STEPS_PER_MM
}

/// The widest a track can be, and what is in the way of more.
#[derive(Debug, Clone, PartialEq)]
pub struct Room {
    pub width: f64,
    /// From the middle of the tracks to what is nearest.
    pub from_middle: f64,
    pub beside: String,
}

/// Least distance between a point and a line.
pub(crate) fn off_line(p: Point, a: Point, b: Point) -> f64 {
    let d = [b[0] - a[0], b[1] - a[1]];
    let len2 = d[0] * d[0] + d[1] * d[1];
    let k = if len2 < 1e-18 {
        0.0
    } else {
        (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / len2).clamp(0.0, 1.0)
    };
    distance(p, [a[0] + d[0] * k, a[1] + d[1] * k])
}

/// Least distance between two lines, 0 if they cross.
fn between(a: Point, b: Point, c: Point, d: Point) -> f64 {
    let side = |p: Point, q: Point, r: Point| {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    if side(a, b, c) * side(a, b, d) < 0.0 && side(c, d, a) * side(c, d, b) < 0.0 {
        return 0.0;
    }
    off_line(a, c, d)
        .min(off_line(b, c, d))
        .min(off_line(c, a, b))
        .min(off_line(d, a, b))
}

/// No more than the distance between two lines, at a fraction of the work.
fn at_least(a: Point, b: Point, c: Point, d: Point) -> f64 {
    let along = |k: usize| {
        let below = c[k].min(d[k]) - a[k].max(b[k]);
        let above = a[k].min(b[k]) - c[k].max(d[k]);
        below.max(above)
    };
    along(0).max(along(1))
}

/// How wide some tracks of one net can get, keeping `clearance` to other nets and to the board's
/// edge. Zones don't count: KiCad makes way for a track when it fills them again. None if nothing
/// is near.
#[must_use]
pub fn room_for(board: &BoardLayout, tracks: &[usize], clearance: f64) -> Option<Room> {
    let mut tightest: Option<(f64, String)> = None;
    let least = Cell::new(f64::INFINITY);
    let mut offer = |gap: f64, what: &dyn Fn() -> String| {
        if gap < least.get() {
            least.set(gap);
            tightest = Some((gap, what()));
        }
    };
    // Most of a board is further away than what was found already.
    let is_far = |from: Point, to: Point, c: Point, d: Point, reach: f64| {
        at_least(from, to, c, d) - reach > least.get() + 1e-9
    };
    let net_name = |n: usize| board.nets.get(n).map_or("another net", String::as_str);
    for t in tracks.iter().filter_map(|&i| board.tracks.get(i)) {
        let Track {
            net,
            layer,
            from,
            to,
            ..
        } = *t;
        for o in board
            .tracks
            .iter()
            .filter(|o| o.net != net && o.layer == layer)
        {
            if is_far(from, to, o.from, o.to, o.width / 2.0) {
                continue;
            }
            offer(between(from, to, o.from, o.to) - o.width / 2.0, &|| {
                format!("a track of {}", net_name(o.net))
            });
        }
        for v in board
            .vias
            .iter()
            .filter(|v| v.net != net && (v.layers.0..=v.layers.1).contains(&layer))
        {
            if is_far(from, to, v.at, v.at, v.size / 2.0) {
                continue;
            }
            offer(off_line(v.at, from, to) - v.size / 2.0, &|| {
                format!("a via of {}", net_name(v.net))
            });
        }
        for p in &board.pads {
            if p.net == Some(net) || !p.layers.contains(&layer) {
                continue;
            }
            if is_far(from, to, p.at, p.at, p.reach())
                || off_line(p.at, from, to) - p.reach() > 10.0
            {
                continue;
            }
            for shape in p.shape() {
                let gap = (0..shape.len())
                    .map(|k| between(from, to, shape[k], shape[(k + 1) % shape.len()]))
                    .fold(f64::INFINITY, f64::min);
                offer(gap, &|| format!("{} pin {}", p.reference, p.number));
            }
        }
        for pair in board.edges.iter().flat_map(|e| e.windows(2)) {
            if is_far(from, to, pair[0], pair[1], 0.0) {
                continue;
            }
            offer(between(from, to, pair[0], pair[1]), &|| {
                "the edge of the board".to_string()
            });
        }
    }
    let (gap, beside) = tightest?;
    let width = (2.0 * (gap - clearance) * STEPS_PER_MM + 1e-6).floor() / STEPS_PER_MM;
    Some(Room {
        width: width.max(0.0),
        from_middle: gap,
        beside,
    })
}

/// The tracks that go on from this one with the same width, up to the next pad, via or branch.
#[must_use]
pub fn stretch(board: &BoardLayout, track: usize) -> Vec<usize> {
    let Some(first) = board.tracks.get(track) else {
        return Vec::new();
    };
    let near = |a: Point, b: Point| distance(a, b) < 1e-3;
    let meets = |p: Point| -> Vec<usize> {
        board
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.net == first.net && t.layer == first.layer)
            .filter(|(_, t)| near(t.from, p) || near(t.to, p))
            .map(|(i, _)| i)
            .collect()
    };
    let ends_here = |p: Point| {
        board
            .vias
            .iter()
            .any(|v| v.net == first.net && near(v.at, p))
            || board.pads.iter().any(|d| {
                d.net == Some(first.net) && d.layers.contains(&first.layer) && d.contains(p, 0.0)
            })
    };
    let mut found = vec![track];
    let mut todo = vec![first.from, first.to];
    while let Some(p) = todo.pop() {
        let here = meets(p);
        if here.len() != 2 || ends_here(p) {
            continue;
        }
        for i in here {
            let t = &board.tracks[i];
            if !found.contains(&i) && (t.width - first.width).abs() < 1e-6 {
                found.push(i);
                todo.push(if near(t.from, p) { t.to } else { t.from });
            }
        }
    }
    found.sort_unstable();
    found
}
