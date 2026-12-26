//! Which part of a board gets too hot, why, and what would cool it.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;

use probio_kicad::layout::{distance, is_inside, BoardLayout, Fill, Pad, Point, Via};
use probio_kicad::part_data::{inside_heating, package_heating, package_stores, stands_free};
use probio_kicad::schematic::is_ground_name;
use probio_kicad::SchematicDocument;
use probio_kicad::{figure, About, Assumption, Assumptions};
use serde::Serialize;

use super::heat::{warm, Air, Heat, HeatMap, Source, Warmth};
use super::patch::Patch;
use super::room::{room_for, stretch};
use super::switching::LoopVerdict;
use super::trial::{is_clear, nearby, FlowMap};
use super::BoardCopper;
use crate::checks::effects::Proposal;
use crate::checks::BoardFlows;

mod in_time;
pub use in_time::{HeatInTime, PlaceInTime, Pulse};

/// From the inside of a small package, such as SOT-23, to the board under it, in kelvin per watt.
const SMALL_PACKAGE_K_W: f64 = 150.0;

/// What most chips are rated for, inside.
pub const USUAL_LIMIT_C: f64 = 125.0;
/// What ordinary FR-4 takes for years.
const BOARD_LIMIT_C: f64 = 105.0;
/// How far measurements and this lie apart, as part of the warming.
const UNSURE: f64 = 0.15;
/// Less heat than this is not worth a line.
const LEAST_W: f64 = 1e-3;
/// How far new copper reaches from a part, and how far where it takes the place of a ground zone.
const POUR_MM: f64 = 12.0;
const INSTEAD_MM: f64 = 8.0;
const MOST_VIAS: usize = 16;
const VIA: (f64, f64) = (0.6, 0.3);

/// What the user says about the surroundings.
#[derive(Debug, Clone, PartialEq)]
pub struct Surroundings {
    pub air_c: f64,
    pub limit_c: f64,
    /// Heat of parts in watts, in place of what the simulation gives.
    pub watts: BTreeMap<String, f64>,
}

impl Default for Surroundings {
    fn default() -> Self {
        Self {
            air_c: super::heat::AIR_C,
            limit_c: USUAL_LIMIT_C,
            watts: BTreeMap::new(),
        }
    }
}

impl Surroundings {
    /// The usual, with what the project says about its parts and the air.
    #[must_use]
    pub fn given(given: &Assumptions) -> Self {
        let usual = Self::default();
        let number = |name: &str| given.number(About::Board, name);
        let watts =
            |a: &Assumption| Some((a.part.clone()?, given.number(a.about(), figure::WATTS)?));
        Self {
            air_c: number(figure::AIR_C).unwrap_or(usual.air_c),
            limit_c: number(figure::PART_LIMIT_C).unwrap_or(usual.limit_c),
            watts: given.0.iter().filter_map(watts).collect(),
        }
    }

    /// An error is for the user to read.
    pub fn checked(self) -> Result<Self, String> {
        if !(-60.0..=150.0).contains(&self.air_c) {
            return Err("The air must be between −60 and 150 °C.".to_string());
        }
        if !(self.limit_c > self.air_c && self.limit_c <= 300.0) {
            return Err("The limit must be above the air and at most 300 °C.".to_string());
        }
        match self
            .watts
            .iter()
            .find(|(_, w)| !(0.0..=1000.0).contains(*w))
        {
            Some((part, _)) => Err(format!("The heat of {part} must be from 0 to 1000 W.")),
            None => Ok(self),
        }
    }
}

/// A part that gives off heat. All in °C.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WarmPart {
    pub part: String,
    pub watts: f64,
    /// The user said so.
    pub is_given: bool,
    /// The board under it. None if it is not on the board or stands free of it.
    pub board_c: Option<f64>,
    /// Inside it, if its package is known.
    pub inside_c: Option<f64>,
    pub limit_c: f64,
}

impl WarmPart {
    fn hottest(&self) -> Option<f64> {
        self.inside_c.or(self.board_c)
    }

    /// Below 0 it is too hot.
    fn margin(&self) -> f64 {
        let inside = self.inside_c.map_or(f64::INFINITY, |c| self.limit_c - c);
        inside.min(self.board_c.map_or(f64::INFINITY, |c| BOARD_LIMIT_C - c))
    }
}

/// A track with its current.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WarmTrack {
    pub index: usize,
    pub net: String,
    pub layer: String,
    pub width: f64,
    pub amps: f64,
    pub c: f64,
    pub at: Point,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HeatReport {
    pub verdict: LoopVerdict,
    pub headline: String,
    pub because: String,
    pub todo: String,
    pub air_c: f64,
    pub watts: f64,
    /// Part of it that is lost in tracks, zones and vias.
    pub copper_watts: f64,
    /// Those with least to spare first.
    pub parts: Vec<WarmPart>,
    pub tracks: Vec<WarmTrack>,
    /// Chips that give off heat that nobody knows.
    pub unknown: Vec<String>,
    /// Degrees above the air, by layer.
    pub map: Option<FlowMap>,
    pub middle: Option<Point>,
}

/// Something that would make the hottest place cooler, solved in place.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HeatFix {
    pub text: String,
    pub proposal: Proposal,
    /// The same place as in the report, with the change.
    pub c: f64,
    pub verdict: LoopVerdict,
    pub outline: Vec<Vec<Point>>,
    pub layer: usize,
    pub map: FlowMap,
}

#[derive(Debug)]
enum Place {
    Part(usize),
    Track(usize),
}

/// The heat of a board, solved.
#[derive(Debug)]
pub struct BoardHeat<'a> {
    copper: &'a BoardCopper,
    around: Surroundings,
    heat: Heat,
    /// Of each source in `heat`: which line of the report.
    sources: Vec<usize>,
    footprints: Vec<String>,
    hottest: Option<Place>,
    pub report: HeatReport,
}

fn picture(w: &Warmth) -> FlowMap {
    let grid = &w.map;
    let clean = |m: &HeatMap| {
        let of = m.warming_c.iter();
        of.map(|v| if v.is_finite() { *v } else { 0.0 }).collect()
    };
    let mut layers: Vec<(usize, Vec<f64>)> = w.layers.iter().map(clean).enumerate().collect();
    // Where the board was looked at more closely, only the picture of the warmer side knows.
    if let Some(top) = layers.first_mut() {
        for (v, near) in top.1.iter_mut().zip(&grid.warming_c) {
            if near.is_finite() {
                *v = v.max(*near);
            }
        }
    }
    FlowMap {
        origin: grid.origin,
        pitch: grid.pitch,
        columns: grid.columns,
        layers,
    }
}

impl<'a> BoardHeat<'a> {
    /// Solve a board with what the last run sends through it.
    #[must_use]
    pub fn new(
        doc: &SchematicDocument,
        copper: &'a BoardCopper,
        flows: &BoardFlows,
        around: Surroundings,
    ) -> Self {
        let board = &copper.layout;
        let mut heat = flows.heat_in(copper);
        heat.parts.clear();
        let mut watts: BTreeMap<&str, f64> = BTreeMap::new();
        for h in flows.heat.iter().filter(|h| h.watts >= LEAST_W) {
            watts.insert(&h.part, h.watts);
        }
        for (part, w) in &around.watts {
            watts.insert(part, *w);
        }
        let (mut parts, mut sources, mut footprints) = (Vec::new(), Vec::new(), Vec::new());
        for (part, watts) in watts {
            let known = doc.components.iter().find(|c| c.part == part);
            let footprint = known.and_then(|c| c.prop("Footprint")).unwrap_or_default();
            if !stands_free(footprint) {
                if let Some(mut source) = Source::of_part(board, part, watts) {
                    source.stores = package_stores(footprint).unwrap_or(0.0);
                    heat.parts.push(source);
                    sources.push(parts.len());
                }
            }
            footprints.push(footprint.to_string());
            parts.push(WarmPart {
                part: part.to_string(),
                watts,
                is_given: around.watts.contains_key(part),
                board_c: None,
                inside_c: None,
                limit_c: around.limit_c,
            });
        }
        let is_given = |p: &String| around.watts.contains_key(p);
        let report = HeatReport {
            verdict: LoopVerdict::Open,
            headline: String::new(),
            because: String::new(),
            todo: String::new(),
            air_c: around.air_c,
            watts: 0.0,
            copper_watts: 0.0,
            parts,
            tracks: Vec::new(),
            unknown: flows
                .unknown
                .iter()
                .filter(|p| !is_given(p))
                .cloned()
                .collect(),
            map: None,
            middle: None,
        };
        let mut out = Self {
            copper,
            around,
            heat,
            sources,
            footprints,
            hottest: None,
            report,
        };
        let warmth = warm(board, &out.heat, Air::Still(out.around.air_c));
        out.judge(warmth.as_ref());
        out
    }

    /// Temperatures of the parts, for how warm the board is.
    fn temperatures(&self, warmth: Option<&Warmth>) -> Vec<WarmPart> {
        let air = self.around.air_c;
        let mut parts = self.report.parts.clone();
        for (k, p) in parts.iter_mut().enumerate() {
            let footprint = &self.footprints[k];
            if stands_free(footprint) {
                p.inside_c = package_heating(footprint).map(|r| air + r * p.watts);
                continue;
            }
            let source = self.sources.iter().position(|s| *s == k);
            p.board_c = source.and_then(|s| Some(air + warmth?.parts.get(s)?));
            p.inside_c = p
                .board_c
                .and_then(|b| Some(b + inside_heating(footprint)? * p.watts));
        }
        parts
    }

    fn judge(&mut self, warmth: Option<&Warmth>) {
        let board = &self.copper.layout;
        let air = self.around.air_c;
        let mut parts = self.temperatures(warmth);
        let mut hottest = parts
            .iter()
            .enumerate()
            .filter(|(_, p)| p.margin().is_finite())
            .min_by(|a, b| a.1.margin().total_cmp(&b.1.margin()))
            .map(|(k, p)| (Place::Part(k), p.margin()));
        let mut tracks: Vec<WarmTrack> = Vec::new();
        if let Some(w) = warmth {
            let mut all: Vec<&(usize, f64)> = w.tracks.iter().collect();
            all.sort_by(|a, b| b.1.total_cmp(&a.1));
            let mut seen = HashSet::new();
            for &(index, warming) in all {
                let t = &board.tracks[index];
                let amps = self.heat.tracks.iter().find(|h| h.0 == index);
                let amps = amps.map_or(0.0, |h| h.1);
                // What only lies beside something hot is not for the list.
                let own = super::warming_c(amps, t.width, board.layers[t.layer].thickness_mm);
                if own < 1.0 || !seen.insert((t.net, t.layer, t.width.to_bits())) {
                    continue;
                }
                tracks.push(WarmTrack {
                    index,
                    net: board.nets[t.net].clone(),
                    layer: board.layers[t.layer].name.clone(),
                    width: t.width,
                    amps,
                    c: air + warming,
                    at: [0, 1].map(|k| (t.from[k] + t.to[k]) / 2.0),
                });
                if tracks.len() == 6 {
                    break;
                }
            }
        }
        if let Some(t) = tracks.first() {
            let margin = BOARD_LIMIT_C - t.c;
            if hottest.as_ref().map_or(true, |h| margin < h.1) {
                hottest = Some((Place::Track(t.index), margin));
            }
        }
        self.report.watts = warmth.map_or(0.0, |w| w.watts);
        self.report.copper_watts = warmth.map_or(0.0, |w| w.copper_watts);
        self.report.map = warmth.map(picture);
        self.report.tracks = tracks;
        self.report.parts.clone_from(&parts);
        let place = hottest.map(|h| h.0);
        self.report.verdict = match self.verdict_of(place.as_ref(), &parts) {
            // Whatever gives off heat that nobody knows may be the hottest.
            LoopVerdict::Good if !self.report.unknown.is_empty() || self.is_inside_in_doubt() => {
                LoopVerdict::Open
            }
            verdict => verdict,
        };
        self.explain(place.as_ref());
        self.report.middle = match &place {
            Some(Place::Part(k)) => {
                let of = |f: &&probio_kicad::layout::Footprint| f.reference == parts[*k].part;
                let corners = board.footprints.iter().find(of).map(|f| f.corners);
                corners.map(|c| [0, 1].map(|k| (c[0][k] + c[2][k]) / 2.0))
            }
            Some(Place::Track(_)) => self.report.tracks.first().map(|t| t.at),
            None => None,
        };
        self.hottest = place;
        // The place in the list changes, but not the part.
        let mut order: Vec<usize> = (0..parts.len()).collect();
        order.sort_by(|a, b| parts[*a].margin().total_cmp(&parts[*b].margin()));
        parts = order.iter().map(|&k| parts[k].clone()).collect();
        self.sources = self
            .sources
            .iter()
            .map(|s| order.iter().position(|k| k == s).unwrap_or(*s))
            .collect();
        self.footprints = order.iter().map(|&k| self.footprints[k].clone()).collect();
        if let Some(Place::Part(k)) = &mut self.hottest {
            *k = order.iter().position(|o| *o == *k).unwrap_or(0);
        }
        self.report.parts = parts;
    }

    /// Good if there is room for what the estimate may be off by.
    fn verdict_of(&self, place: Option<&Place>, parts: &[WarmPart]) -> LoopVerdict {
        let air = self.around.air_c;
        let of = |c: f64, limit: f64| match c {
            c if c + UNSURE * (c - air) <= limit => LoopVerdict::Good,
            c if c - UNSURE * (c - air) <= limit => LoopVerdict::Risky,
            _ => LoopVerdict::Bad,
        };
        match place {
            None => LoopVerdict::Open,
            Some(Place::Track(_)) => {
                let c = self.report.tracks.first().map_or(air, |t| t.c);
                of(c, BOARD_LIMIT_C)
            }
            Some(Place::Part(k)) => {
                let p = &parts[*k];
                let board = p.board_c.map(|c| of(c, BOARD_LIMIT_C));
                let inside = p.inside_c.map(|c| of(c, p.limit_c));
                let all = [board, inside];
                if all.contains(&Some(LoopVerdict::Bad)) {
                    LoopVerdict::Bad
                } else if all.contains(&Some(LoopVerdict::Risky)) {
                    LoopVerdict::Risky
                } else {
                    LoopVerdict::Good
                }
            }
        }
    }

    /// A part of a package that nobody knows could be too hot inside, were it a small one.
    fn is_inside_in_doubt(&self) -> bool {
        self.report.parts.iter().any(|p| {
            let under = p.board_c.filter(|_| p.inside_c.is_none());
            under.is_some_and(|c| c + SMALL_PACKAGE_K_W * p.watts > p.limit_c)
        })
    }

    fn is_fine(&self) -> bool {
        matches!(self.report.verdict, LoopVerdict::Good | LoopVerdict::Open)
    }

    fn explain(&mut self, place: Option<&Place>) {
        let air = self.around.air_c;
        let is_good = self.is_fine();
        let most = if self.report.verdict == LoopVerdict::Good {
            "All temperatures within limits"
        } else {
            "Within limits for all known heat sources"
        };
        let missing = match &self.report.unknown[..] {
            [] => String::new(),
            all => format!(" Not included, dissipation not known: {}.", name_some(all)),
        };
        let (headline, because, todo) = match place {
            None => (
                "No heat source known".to_string(),
                format!("No significant dissipation in the last run.{missing}"),
                "Enter the dissipation of a part to include it.".to_string(),
            ),
            Some(Place::Track(_)) => {
                let t = &self.report.tracks[0];
                (
                    if is_good {
                        format!("{most}: {:.0} °C at most", t.c)
                    } else {
                        format!("A track of {} reaches about {:.0} °C", t.net, t.c)
                    },
                    format!(
                        "{:.2} A (RMS) through {} mm on {}, in air of {air:.0} °C.{missing}",
                        t.amps, t.width, t.layer
                    ),
                    if is_good {
                        String::new()
                    } else {
                        "Widen it, or add a zone or a second track in parallel.".to_string()
                    },
                )
            }
            Some(Place::Part(k)) => {
                let p = self.report.parts[*k].clone();
                self.explain_part(&p, *k, is_good.then_some(most), &missing)
            }
        };
        self.report.headline = headline;
        self.report.because = because;
        self.report.todo = todo;
    }

    fn explain_part(
        &self,
        p: &WarmPart,
        k: usize,
        is_good: Option<&str>,
        missing: &str,
    ) -> (String, String, String) {
        let air = self.around.air_c;
        let c = p.hottest().unwrap_or(air);
        // Without its package, only the board is known.
        let under = if p.inside_c.is_some() {
            ""
        } else {
            "The board under "
        };
        let headline = match is_good {
            Some(most) => format!("{most}. Hottest: {} at about {c:.0} °C", p.part),
            None => format!("{under}{} reaches about {c:.0} °C", p.part),
        };
        let is_good = is_good.is_some();
        let heat = watts(p.watts);
        let Some(board_c) = p.board_c else {
            let because = format!(
                "It dissipates {heat} and stands off the board, cooled by air only.{missing}"
            );
            let todo = if is_good { "" } else { "Add a heatsink." };
            return (headline, because, todo.to_string());
        };
        // How warm its place is without it.
        let mut others = self.heat.clone();
        let source = self.sources.iter().position(|s| *s == k);
        if let Some(s) = source {
            others.parts[s].watts = 0.0;
        }
        let beside = warm(&self.copper.layout, &others, Air::Still(air))
            .zip(source)
            .map_or(0.0, |(w, s)| w.parts[s]);
        let inside = p.inside_c.map(|c| c - board_c);
        let mut because =
            format!("It dissipates {heat}. The board under it reaches {board_c:.0} °C");
        if beside > 3.0 {
            let _ = write!(because, ", {beside:.0} °C of that from neighbouring parts");
        }
        match inside {
            Some(d) => {
                let _ = write!(because, ", and its inside is {d:.0} °C warmer.");
            }
            None => because
                .push_str(". Its inside is warmer still, by how much its package does not tell."),
        }
        because.push_str(missing);
        let own = board_c - air - beside;
        let todo = if is_good {
            ""
        } else if inside.is_some_and(|d| d > own.max(beside)) {
            "The package dominates, so more copper has little effect. Use a larger package, or reduce its dissipation."
        } else if beside > own {
            "Move it away from the neighbouring heat sources."
        } else {
            "Add copper around it, or reduce its dissipation."
        };
        (headline, because, todo.to_string())
    }

    /// What would help the hottest place, best first, each solved. None if `progress` says to stop.
    pub fn improve(&self, progress: &mut dyn FnMut(f64) -> bool) -> Option<Vec<HeatFix>> {
        let trials = match &self.hottest {
            _ if self.is_fine() => Vec::new(),
            Some(Place::Track(index)) => self.wider(*index),
            Some(Place::Part(k)) => self.more_copper(&self.report.parts[*k].part),
            None => Vec::new(),
        };
        let count = trials.len();
        let mut found = Vec::new();
        for (n, trial) in trials.into_iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            if !progress(n as f64 / count as f64) {
                return None;
            }
            let Some(w) = warm(&trial.board, &self.heat, Air::Still(self.around.air_c)) else {
                continue;
            };
            let parts = self.temperatures(Some(&w));
            let (c, before, limit) = match &self.hottest {
                Some(Place::Part(k)) => {
                    let of = |p: &WarmPart| {
                        // Of the two that count, the one closer to its limit.
                        match (p.inside_c, p.board_c) {
                            (Some(i), Some(b)) if p.limit_c - i > BOARD_LIMIT_C - b => {
                                (b, BOARD_LIMIT_C)
                            }
                            (Some(i), _) => (i, p.limit_c),
                            (None, b) => (b.unwrap_or(self.around.air_c), BOARD_LIMIT_C),
                        }
                    };
                    let (c, limit) = of(&parts[*k]);
                    (c, self.report.parts[*k].hottest().unwrap_or(c), limit)
                }
                Some(Place::Track(index)) => {
                    let c = self.around.air_c + w.track(*index).unwrap_or(0.0);
                    (c, self.report.tracks[0].c, BOARD_LIMIT_C)
                }
                None => continue,
            };
            let rise = before - self.around.air_c;
            if before - c < 0.05 * rise {
                continue;
            }
            let off = UNSURE * (c - self.around.air_c);
            let verdict = if c + off <= limit {
                LoopVerdict::Good
            } else if c - off <= limit {
                LoopVerdict::Risky
            } else {
                LoopVerdict::Bad
            };
            found.push(HeatFix {
                proposal: Proposal::Copper {
                    patch: Patch::between(&self.copper.layout, &trial.board),
                    adds: Vec::new(),
                },
                text: trial.text,
                c,
                verdict,
                outline: trial.outline,
                layer: trial.layer,
                map: picture(&w),
            });
        }
        found.sort_by(|a, b| a.c.total_cmp(&b.c));
        Some(found)
    }

    fn wider(&self, index: usize) -> Vec<Trial> {
        let board = &self.copper.layout;
        let along = stretch(board, index);
        let now = board.tracks[index].width;
        let most = room_for(board, &along, self.copper.clearance_mm).map_or(now * 3.0, |r| r.width);
        let mut widths = vec![(now * 2.0).min(most), most.min(now * 4.0)];
        widths.dedup_by(|a, b| (*a - *b).abs() < 0.05);
        widths
            .into_iter()
            .map(|w| (w * 20.0 + 1e-6).floor() / 20.0)
            .filter(|w| *w > now * 1.05)
            .map(|width| {
                let mut changed = board.clone();
                for &t in &along {
                    changed.tracks[t].width = width;
                }
                let length: f64 = along
                    .iter()
                    .map(|&t| distance(board.tracks[t].from, board.tracks[t].to))
                    .sum();
                Trial {
                    text: format!("{width} mm wide over {length:.0} mm"),
                    outline: along
                        .iter()
                        .map(|&t| strip(board.tracks[t].from, board.tracks[t].to, width))
                        .collect(),
                    layer: board.tracks[index].layer,
                    board: changed,
                }
            })
            .collect()
    }

    fn more_copper(&self, part: &str) -> Vec<Trial> {
        let board = &self.copper.layout;
        let pads: Vec<&Pad> = board.pads.iter().filter(|p| p.reference == part).collect();
        let size = |p: &&Pad| p.half()[0] * p.half()[1];
        // Heat leaves through the largest pad, and in the smallest packages through ground.
        let ground = |p: &&Pad| p.net.is_some_and(|n| is_ground_name(&board.nets[n]));
        let Some(pad) = pads
            .iter()
            .copied()
            .filter(|p| p.net.is_some())
            .max_by(|a, b| {
                let key = |p: &Pad| size(&p) * if ground(&p) { 1.5 } else { 1.0 };
                key(a).total_cmp(&key(b))
            })
        else {
            return Vec::new();
        };
        let (Some(net), Some(&side)) = (pad.net, pad.layers.first()) else {
            return Vec::new();
        };
        let name = &board.nets[net];
        let last = board.layers.len() - 1;
        let mut out = Vec::new();

        let mut local = nearby(board, pad.at, pad.reach() + 6.0);
        let vias = vias_around(&mut local, pad, net, last);
        let holes = |vias: &[Via]| -> Vec<Vec<Point>> {
            vias.iter().map(|v| ring(v.at, v.size / 2.0)).collect()
        };
        let reaches = |l: usize| {
            let at = |f: &&Fill| f.net == net && f.layer == l;
            board
                .fills
                .iter()
                .filter(at)
                .any(|f| vias.iter().any(|v| is_inside(&f.outline, v.at)))
        };
        let through = format!("{} vias of {} mm at {part}", vias.len(), VIA.1);
        let with_vias = |copy: &mut BoardLayout| copy.vias.extend(vias.iter().cloned());
        if vias.len() > 1 && (0..=last).any(|l| l != side && reaches(l)) {
            let mut copy = board.clone();
            with_vias(&mut copy);
            out.push(Trial {
                text: format!("{through}, to {name}"),
                outline: holes(&vias),
                layer: side,
                board: copy,
            });
        }
        let mut pour = |sides: &[usize], needs_vias: bool| {
            if needs_vias && vias.len() < 2 {
                return;
            }
            let mut copy = board.clone();
            if needs_vias {
                with_vias(&mut copy);
            }
            let seeds: Vec<Point> = std::iter::once(pad.at)
                .chain(vias.iter().filter(|_| needs_vias).map(|v| v.at))
                .collect();
            let mut outline = if needs_vias { holes(&vias) } else { Vec::new() };
            let (mut area, mut names, mut instead) = (0.0, Vec::new(), false);
            for &l in sides {
                let starts = if l == side { &seeds[..1] } else { &seeds[1..] };
                let more = free_copper(&copy, net, l, pad.at, starts, self.copper.clearance_mm);
                if more.mm2 < 30.0 {
                    continue;
                }
                area += more.mm2;
                instead |= more.is_instead;
                names.push(board.layers[l].name.as_str());
                if l == side || sides.len() == 1 {
                    outline.extend(more.outline);
                }
                copy.fills.extend(more.fills);
            }
            if names.is_empty() {
                return;
            }
            let on = names.join(" and ");
            let and = if needs_vias {
                format!(", with {through}")
            } else {
                String::new()
            };
            out.push(Trial {
                text: format!(
                    "{:.0} mm² more of {name} on {on}{}{and}",
                    (area / 10.0).round() * 10.0,
                    if instead { " in place of ground" } else { "" },
                ),
                outline,
                layer: if sides.contains(&side) {
                    side
                } else {
                    sides[0]
                },
                board: copy,
            });
        };
        pour(&[side], false);
        if last > 0 {
            let other = if side == 0 { last } else { 0 };
            pour(&[side, other], true);
        }
        out
    }
}

struct Trial {
    text: String,
    outline: Vec<Vec<Point>>,
    layer: usize,
    board: BoardLayout,
}

fn watts(w: f64) -> String {
    if w < 1.0 {
        format!("{:.0} mW", w * 1e3)
    } else {
        format!("{w:.2} W")
    }
}

fn name_some(all: &[String]) -> String {
    match all {
        [one] => one.clone(),
        [first @ .., last] if all.len() <= 4 => format!("{} and {last}", first.join(", ")),
        _ => format!("{} and {} more", all[..3].join(", "), all.len() - 3),
    }
}

fn ring(at: Point, r: f64) -> Vec<Point> {
    (0..12)
        .map(|k| (f64::from(k) * std::f64::consts::PI / 6.0).sin_cos())
        .map(|(s, c)| [at[0] + r * c, at[1] + r * s])
        .collect()
}

fn strip(a: Point, b: Point, width: f64) -> Vec<Point> {
    let length = distance(a, b).max(1e-9);
    let side = [
        (a[1] - b[1]) / length * width / 2.0,
        (b[0] - a[0]) / length * width / 2.0,
    ];
    let at = |p: Point, k: f64| [p[0] + k * side[0], p[1] + k * side[1]];
    vec![at(a, 1.0), at(b, 1.0), at(b, -1.0), at(a, -1.0)]
}

/// Vias in and close around a pad, where they come near nothing else on any layer.
fn vias_around(local: &mut BoardLayout, pad: &Pad, net: usize, last: usize) -> Vec<Via> {
    const STEP: f64 = 0.9;
    let mut spots: Vec<(f64, Point)> = Vec::new();
    for x in -12..=12 {
        for y in -12..=12 {
            let at = [
                pad.at[0] + f64::from(x) * STEP,
                pad.at[1] + f64::from(y) * STEP,
            ];
            // Within the pad, or so close that its copper is easily joined.
            if pad.contains(at, VIA.0 / 2.0 + 0.7) {
                spots.push((distance(at, pad.at), at));
            }
        }
    }
    spots.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<Via> = Vec::new();
    for (_, at) in spots {
        let far = |v: &Via| distance(v.at, at) > VIA.0 + 0.1;
        if out.len() == MOST_VIAS || !local.vias.iter().all(far) {
            continue;
        }
        if (0..=last).all(|l| is_clear(local, net, l, [at, at], VIA.0)) {
            let via = Via {
                net,
                at,
                size: VIA.0,
                drill: VIA.1,
                layers: (0, last),
            };
            local.vias.push(via.clone());
            out.push(via);
        }
    }
    out
}

struct Free {
    /// As strips.
    fills: Vec<Fill>,
    /// Around all of it.
    outline: Vec<Vec<Point>>,
    mm2: f64,
    /// Some of it was ground.
    is_instead: bool,
}

/// Lines around the squares that are on, in a grid of `wide` columns, as corners of the grid.
fn contours(on: &[bool], wide: usize) -> Vec<Vec<[usize; 2]>> {
    let rows = on.len() / wide;
    let is_on = |x: usize, y: usize| x < wide && y < rows && on[y * wide + x];
    // From each corner, where its lines go, with the squares on their right.
    let mut lines: BTreeMap<[usize; 2], Vec<[usize; 2]>> = BTreeMap::new();
    for y in 0..rows {
        for x in (0..wide).filter(|&x| is_on(x, y)) {
            let mut side = |free: bool, a: [usize; 2], b: [usize; 2]| {
                if free {
                    lines.entry(a).or_default().push(b);
                }
            };
            side(y == 0 || !is_on(x, y - 1), [x, y], [x + 1, y]);
            side(!is_on(x + 1, y), [x + 1, y], [x + 1, y + 1]);
            side(!is_on(x, y + 1), [x + 1, y + 1], [x, y + 1]);
            side(x == 0 || !is_on(x - 1, y), [x, y + 1], [x, y]);
        }
    }
    let mut out = Vec::new();
    while let Some(start) = lines.keys().next().copied() {
        let mut path: Vec<[usize; 2]> = vec![start];
        let mut at = start;
        while let Some(next) = lines.get_mut(&at).and_then(Vec::pop) {
            if lines[&at].is_empty() {
                lines.remove(&at);
            }
            // Straight on: the corner between is none.
            if let [.., a, b] = path[..] {
                if (a[0] == b[0] && b[0] == next[0]) || (a[1] == b[1] && b[1] == next[1]) {
                    path.pop();
                }
            }
            if next == start {
                break;
            }
            path.push(next);
            at = next;
        }
        out.push(path);
    }
    out
}

/// Copper that could still be filled around a place and is joined to these points.
fn free_copper(
    board: &BoardLayout,
    net: usize,
    layer: usize,
    middle: Point,
    starts: &[Point],
    clearance: f64,
) -> Free {
    const STEP: f64 = 0.4;
    const HALF: i32 = 30;
    #[allow(clippy::cast_sign_loss)]
    let wide = (2 * HALF + 1) as usize;
    let place = |k: usize, from: f64| {
        let n = i32::try_from(k).unwrap_or(0) - HALF;
        from + f64::from(n) * STEP
    };
    let at = |i: usize| [place(i % wide, middle[0]), place(i / wide, middle[1])];
    let near = nearby(board, middle, POUR_MM + 2.0);
    // The far corner of a square, and what has to stay between.
    let keep = clearance + STEP * 0.71;
    let fills: Vec<&Fill> = board.fills.iter().filter(|f| f.layer == layer).collect();
    let outlines: Vec<&Vec<Point>> = board.edges.iter().filter(|e| e.len() > 2).collect();
    let is_free = |p: Point| {
        let track = |t: &probio_kicad::layout::Track| {
            t.net == net
                || t.layer != layer
                || super::room::off_line(p, t.from, t.to) > t.width / 2.0 + keep
        };
        let via = |v: &Via| v.net == net || distance(v.at, p) > v.size / 2.0 + keep;
        let pad =
            |d: &Pad| d.net == Some(net) || !d.layers.contains(&layer) || !d.contains(p, keep);
        let edge = |e: &&Vec<Point>| {
            e.windows(2)
                .all(|w| super::room::off_line(p, w[0], w[1]) > 0.5 + STEP)
        };
        distance(p, middle) < POUR_MM
            && near.tracks.iter().all(track)
            && near.vias.iter().all(via)
            && near.pads.iter().all(pad)
            && outlines.iter().all(edge)
            && (outlines.is_empty() || outlines.iter().any(|e| is_inside(e, p)))
            // Only ground makes way, as KiCad does it for a zone of higher priority.
            && fills
                .iter()
                .filter(|f| f.net != net && is_inside(&f.outline, p))
                .all(|f| is_ground_name(&board.nets[f.net]) && distance(p, middle) < INSTEAD_MM)
    };
    let free: Vec<bool> = (0..wide * wide).map(|i| is_free(at(i))).collect();
    // Only what the heat can get to.
    let mut joined = vec![false; free.len()];
    let mut next: Vec<usize> = (0..free.len())
        .filter(|&i| free[i] && starts.iter().any(|s| distance(*s, at(i)) < STEP))
        .collect();
    while let Some(i) = next.pop() {
        if std::mem::replace(&mut joined[i], true) {
            continue;
        }
        let (x, y) = (i % wide, i / wide);
        let mut go = |ok: bool, j: usize| {
            if ok && free[j] && !joined[j] {
                next.push(j);
            }
        };
        go(x > 0, i.wrapping_sub(1));
        go(x + 1 < wide, i + 1);
        go(y > 0, i.wrapping_sub(wide));
        go(y + 1 < wide, i + wide);
    }
    let mut out = Vec::new();
    let (mut area, mut instead) = (0.0, false);
    let own: Vec<&&Fill> = fills.iter().filter(|f| f.net == net).collect();
    for y in 0..wide {
        let mut x = 0;
        while x < wide {
            let from = x;
            while x < wide && joined[y * wide + x] {
                let p = at(y * wide + x);
                if !own.iter().any(|f| is_inside(&f.outline, p)) {
                    area += STEP * STEP;
                    instead |= fills
                        .iter()
                        .any(|f| f.net != net && is_inside(&f.outline, p));
                }
                x += 1;
            }
            if x > from {
                let (a, b) = (at(y * wide + from), at(y * wide + x - 1));
                let h = STEP / 2.0;
                let (low, high) = ([a[0] - h, a[1] - h], [b[0] + h, b[1] + h]);
                out.push(Fill {
                    net,
                    layer,
                    outline: vec![low, [high[0], low[1]], high, [low[0], high[1]]],
                });
            }
            x += 1;
        }
    }
    let outline = contours(&joined, wide)
        .into_iter()
        .map(|c| {
            let corner = |[x, y]: [usize; 2]| {
                [
                    place(x, middle[0]) - STEP / 2.0,
                    place(y, middle[1]) - STEP / 2.0,
                ]
            };
            c.into_iter().map(corner).collect()
        })
        .collect();
    Free {
        fills: out,
        outline,
        mm2: area,
        is_instead: instead,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_contour_goes_around_everything_once() {
        // Two squares that touch at a corner, and a ring with a hole.
        let picture = [
            "##......", //
            "##.####.", "..##..#.", "...#..#.", "...####.",
        ];
        let on: Vec<bool> = picture.concat().chars().map(|c| c == '#').collect();
        let found = contours(&on, 8);
        let area = |c: &Vec<[usize; 2]>| -> f64 {
            let at = |k: usize| c[k % c.len()].map(|v| f64::from(u32::try_from(v).unwrap()));
            let twice = |k: usize| at(k)[0] * at(k + 1)[1] - at(k + 1)[0] * at(k)[1];
            (0..c.len()).map(twice).sum::<f64>() / 2.0
        };
        // Holes count against it.
        let total: f64 = found.iter().map(area).sum();
        let count = u32::try_from(on.iter().filter(|c| **c).count()).unwrap();
        assert!((total - f64::from(count)).abs() < 1e-9, "{total} {count}");
        assert!(contours(&[false; 8], 4).is_empty());
        assert_eq!(contours(&[true; 6], 3)[0].len(), 4);
    }
}
