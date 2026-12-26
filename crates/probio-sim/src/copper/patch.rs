//! What a proposed fix changes on a board, small enough to be kept in a list and sent back.

use probio_kicad::layout::{BoardLayout, Fill, Pad, Track, Via};
use serde::{Deserialize, Serialize};

/// Tracks, vias, pads and zones that come to a board, tracks of another width, and pads whose part
/// went elsewhere.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Patch {
    /// Of the board it was made for, see [`stamp`].
    pub board: String,
    /// Tracks by index, with their new width.
    pub widths: Vec<(usize, f64)>,
    pub tracks: Vec<Track>,
    pub vias: Vec<Via>,
    pub pads: Vec<Pad>,
    pub fills: Vec<Fill>,
    /// Pads by index that are no longer there.
    pub freed: Vec<usize>,
}

/// The same for boards in which the same index means the same thing. Widths don't count: the user may
/// try some. As text, because a number in JSON doesn't hold it.
fn stamp(board: &BoardLayout) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    board.nets.hash(&mut h);
    board.layers.len().hash(&mut h);
    let mut put = |net: usize, layer: usize, [x, y]: [f64; 2]| {
        (net, layer, x.to_bits(), y.to_bits()).hash(&mut h);
    };
    for t in &board.tracks {
        put(t.net, t.layer, t.from);
        put(t.net, t.layer, t.to);
    }
    for v in &board.vias {
        put(v.net, v.layers.1, v.at);
    }
    for p in &board.pads {
        put(p.net.unwrap_or(usize::MAX), 0, p.at);
    }
    format!("{:x}", h.finish())
}

impl Patch {
    /// What was done to a copy of a board: things added at the end, widths changed, pads emptied.
    #[must_use]
    pub fn between(before: &BoardLayout, after: &BoardLayout) -> Self {
        fn added<T: Clone>(a: &[T], b: &[T]) -> Vec<T> {
            b.get(a.len()..).unwrap_or_default().to_vec()
        }
        let widths = before.tracks.iter().zip(&after.tracks).enumerate();
        let pads = before.pads.iter().zip(&after.pads).enumerate();
        Self {
            board: stamp(before),
            widths: widths
                .filter(|(_, (a, b))| (a.width - b.width).abs() > 1e-9)
                .map(|(i, (_, b))| (i, b.width))
                .collect(),
            tracks: added(&before.tracks, &after.tracks),
            vias: added(&before.vias, &after.vias),
            pads: added(&before.pads, &after.pads),
            fills: added(&before.fills, &after.fills),
            freed: pads
                .filter(|(_, (a, b))| a.net.is_some() && b.net.is_none())
                .map(|(i, _)| i)
                .collect(),
        }
    }

    /// Some tracks at another width.
    #[must_use]
    pub fn widths(board: &BoardLayout, tracks: &[usize], width: f64) -> Self {
        Self {
            board: stamp(board),
            widths: tracks.iter().map(|&i| (i, width)).collect(),
            ..Self::default()
        }
    }

    /// Only some of the parts that were put on a copy one after the other. `starts` says how many
    /// tracks, vias and pads there were before each.
    #[must_use]
    pub fn some_of(
        before: &BoardLayout,
        after: &BoardLayout,
        starts: &[[usize; 3]],
        chosen: &[usize],
    ) -> Self {
        let mut out = Self {
            board: stamp(before),
            ..Self::default()
        };
        let end = [after.tracks.len(), after.vias.len(), after.pads.len()];
        for &k in chosen {
            let Some(&[t, v, p]) = starts.get(k) else {
                continue;
            };
            let [t1, v1, p1] = starts.get(k + 1).copied().unwrap_or(end);
            out.tracks.extend(after.tracks[t..t1].iter().cloned());
            out.vias.extend(after.vias[v..v1].iter().cloned());
            out.pads.extend(after.pads[p..p1].iter().cloned());
        }
        out
    }

    /// The board with it.
    ///
    /// # Errors
    /// If it was made for another version of the board.
    pub fn on(&self, board: &BoardLayout) -> Result<BoardLayout, String> {
        if self.board != stamp(board) {
            return Err("The board has changed since this was proposed".into());
        }
        let mut out = board.clone();
        for &(i, width) in &self.widths {
            if let Some(t) = out.tracks.get_mut(i) {
                t.width = width;
            }
        }
        for &i in &self.freed {
            if let Some(p) = out.pads.get_mut(i) {
                p.net = None;
                p.reference = String::new();
            }
        }
        let layers = board.layers.len();
        out.tracks
            .extend(self.tracks.iter().filter(|t| t.layer < layers).cloned());
        out.vias
            .extend(self.vias.iter().filter(|v| v.layers.1 < layers).cloned());
        let is_known = |p: &&Pad| p.layers.iter().all(|&l| l < layers);
        out.pads.extend(self.pads.iter().filter(is_known).cloned());
        out.fills
            .extend(self.fills.iter().filter(|f| f.layer < layers).cloned());
        Ok(out)
    }
}
