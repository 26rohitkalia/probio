//! How long a board takes to warm, when a limit is reached, and what pulses of load bring it to.

use probio_kicad::part_data::{inside_heating, stands_free};
use serde::{Deserialize, Serialize};

use super::{watts, BoardHeat, LoopVerdict, BOARD_LIMIT_C, SMALL_PACKAGE_K_W, UNSURE};
use crate::copper::heat::{over_time, warm, Air, Course, Rise, Warmth};

/// How long the load is on. Without a time it stays on, and without a period it comes once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Pulse {
    pub on_s: Option<f64>,
    pub period_s: Option<f64>,
}

impl Pulse {
    /// An error is for the user to read.
    pub fn checked(self) -> Result<Self, String> {
        let is_time = |t: f64| (1e-3..=1e6).contains(&t);
        match (self.on_s, self.period_s) {
            (None, Some(_)) => Err("A period needs a pulse width.".to_string()),
            (Some(on), _) if !is_time(on) => {
                Err("The pulse width must be from 1 ms to 1 000 000 s.".to_string())
            }
            (Some(on), Some(period)) if !(is_time(period) && period > on) => Err(
                "The period must be longer than the pulse, and at most 1 000 000 s.".to_string(),
            ),
            _ => Ok(self),
        }
    }

    fn duty(self) -> f64 {
        self.on_s
            .zip(self.period_s)
            .map_or(1.0, |(on, period)| on / period)
    }
}

/// A part or a track, in time. All in °C and seconds from cold.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlaceInTime {
    /// Reference of the part, or the net of the track.
    pub name: String,
    pub is_track: bool,
    /// Inside the part, if its package is known, or else the board under it.
    pub is_inside: bool,
    /// At the end of the pulse, or of the last of many, or once all has settled.
    pub highest_c: f64,
    pub settled_c: f64,
    pub limit_c: f64,
    /// With the load on all the time. None if it is never reached.
    pub limit_after_s: Option<f64>,
    /// The same if the board warms by as much more as this may be off.
    pub limit_earliest_s: Option<f64>,
    /// To nine tenths of the warming.
    pub settles_s: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HeatInTime {
    pub verdict: LoopVerdict,
    pub headline: String,
    pub because: String,
    pub pulse: Pulse,
    /// Those with least to spare first.
    pub places: Vec<PlaceInTime>,
    /// The first of them with the load on all the time.
    pub seconds: Vec<f64>,
    pub c: Vec<f64>,
    /// Parts that stand off the board.
    pub not_followed: Vec<String>,
}

/// Something with a limit.
struct Watched<'a> {
    name: String,
    is_track: bool,
    is_inside: bool,
    limit_c: f64,
    /// What follows at once: inside of the part, and what is smaller than a square of the board.
    at_once: f64,
    course: &'a Course,
}

/// 40 s, 3 min.
fn say(seconds: f64) -> String {
    let short = |v: f64| match v {
        v if v < 9.95 => format!("{v:.1}").trim_end_matches(".0").to_string(),
        v => format!("{v:.0}"),
    };
    match seconds {
        s if s < 0.95 => format!("{:.0} ms", s * 1e3),
        s if s < 100.0 => format!("{} s", short(s)),
        s if s < 5700.0 => format!("{} min", short(s / 60.0)),
        s => format!("{} h", short(s / 3600.0)),
    }
}

impl BoardHeat<'_> {
    /// Follow the board from cold. None if nothing on it gives off heat.
    #[must_use]
    pub fn in_time(&self, pulse: Pulse) -> Option<HeatInTime> {
        let air = self.around.air_c;
        let (scale, settled) = self.near_the_limit(pulse.duty())?;
        let board = &self.copper.layout;
        let rise = over_time(board, &self.heat.times(scale), Air::Still(air))?;
        let watched = self.watched(&rise, &settled, scale);
        let mut places: Vec<(PlaceInTime, Vec<f64>)> = watched
            .iter()
            .map(|w| self.follow(w, &rise, pulse, scale))
            .collect();
        let spare = |p: &PlaceInTime| (p.limit_c - p.highest_c) / (p.limit_c - air);
        // Under constant load, the first to reach its limit counts.
        let when = |p: &PlaceInTime| match pulse.on_s {
            None => p.limit_after_s.unwrap_or(f64::INFINITY),
            Some(_) => 0.0,
        };
        places.sort_by(|(a, _), (b, _)| {
            let first = when(a).total_cmp(&when(b));
            first.then(spare(a).total_cmp(&spare(b)))
        });
        // Of the inside of a part and the board under it, the closer one is enough.
        let mut seen = std::collections::HashSet::new();
        places.retain(|p| seen.insert((p.0.name.clone(), p.0.is_track)));
        let c = places.first()?.1.clone();
        let places: Vec<PlaceInTime> = places.into_iter().map(|p| p.0).collect();
        let parts = self.report.parts.iter().zip(&self.footprints);
        let not_followed = parts
            .filter(|(p, f)| stands_free(f) && p.watts > 0.0)
            .map(|(p, _)| p.part.clone())
            .collect();
        let mut out = HeatInTime {
            verdict: self.verdict_in_time(&places),
            headline: String::new(),
            because: String::new(),
            pulse,
            places,
            seconds: rise.seconds,
            c,
            not_followed,
        };
        out.explain(self);
        Some(out)
    }

    /// Air takes more from a hot board and copper resists more, so the board is worked out as warm
    /// as it may get, or as it does get if that is less. Returns the share of the heat that was.
    fn near_the_limit(&self, duty: f64) -> Option<(f64, Warmth)> {
        let air = self.around.air_c;
        let of_board = BOARD_LIMIT_C.max(air + 10.0) - air;
        // Close to it from what is known already.
        let parts = self.report.parts.iter().filter_map(|p| p.board_c);
        let tracks = self.report.tracks.iter().map(|t| t.c);
        let known = parts.chain(tracks).fold(air, f64::max) - air;
        let mut scale = duty.min(of_board / known.max(1e-9));
        let mut last = None;
        for _ in 0..6 {
            let w = warm(
                &self.copper.layout,
                &self.heat.times(scale),
                Air::Still(air),
            )?;
            let tracks = w.tracks.iter().map(|t| t.1);
            let most = w.parts.iter().copied().chain(tracks).fold(0.0, f64::max);
            let over = most / of_board;
            last = Some((scale, w));
            if over <= 1.1 {
                break;
            }
            scale /= over;
        }
        last
    }

    fn watched<'a>(&self, rise: &'a Rise, settled: &Warmth, scale: f64) -> Vec<Watched<'a>> {
        let mut out = Vec::new();
        for (k, &line) in self.sources.iter().enumerate() {
            let (part, course) = (&self.report.parts[line], &rise.parts[k]);
            if part.watts <= 0.0 {
                continue;
            }
            let finer = (settled.parts[k] - course.end_c).max(0.0) / scale;
            let of = |inside: Option<f64>, limit_c: f64| Watched {
                name: part.part.clone(),
                is_track: false,
                is_inside: inside.is_some(),
                limit_c,
                at_once: finer + inside.unwrap_or(0.0),
                course,
            };
            out.push(of(None, BOARD_LIMIT_C));
            if let Some(r) = inside_heating(&self.footprints[line]) {
                out.push(of(Some(r * part.watts), part.limit_c));
            }
        }
        for t in &self.report.tracks {
            let Some((_, course)) = rise.tracks.iter().find(|r| r.0 == t.index) else {
                continue;
            };
            let end = settled.track(t.index).unwrap_or(0.0);
            out.push(Watched {
                name: t.net.clone(),
                is_track: true,
                is_inside: false,
                limit_c: BOARD_LIMIT_C,
                at_once: (end - course.end_c).max(0.0) / scale,
                course,
            });
        }
        out
    }

    fn follow(
        &self,
        w: &Watched,
        rise: &Rise,
        pulse: Pulse,
        scale: f64,
    ) -> (PlaceInTime, Vec<f64>) {
        let air = self.around.air_c;
        let settled = w.at_once + w.course.end_c / scale;
        let highest = match (pulse.on_s, pulse.period_s) {
            (None, _) => settled,
            (Some(on), None) => w.at_once + rise.at(w.course, on) / scale,
            (Some(on), Some(period)) => w.at_once + rise.peak(w.course, on, period) / scale,
        };
        // Only what is short of the end is known to be reached.
        let after = |degrees: f64| {
            (degrees < settled)
                .then(|| rise.when(w.course, (degrees - w.at_once) * scale))
                .flatten()
        };
        let place = PlaceInTime {
            name: w.name.clone(),
            is_track: w.is_track,
            is_inside: w.is_inside,
            highest_c: air + highest,
            settled_c: air + settled,
            limit_c: w.limit_c,
            limit_after_s: after(w.limit_c - air),
            limit_earliest_s: after((w.limit_c - air) / (1.0 + UNSURE)),
            settles_s: after(0.9 * settled),
        };
        let course = w.course.warming_c.iter();
        let c = course.map(|c| air + w.at_once + c / scale).collect();
        (place, c)
    }

    fn verdict_in_time(&self, places: &[PlaceInTime]) -> LoopVerdict {
        let air = self.around.air_c;
        let is_over = |by: f64| {
            let over = |p: &PlaceInTime| air + (p.highest_c - air) * by > p.limit_c;
            places.iter().any(over)
        };
        let in_doubt = || {
            places.iter().any(|p| {
                let known = self.report.parts.iter().position(|k| k.part == p.name);
                known.is_some_and(|k| {
                    let part = &self.report.parts[k];
                    inside_heating(&self.footprints[k]).is_none()
                        && p.highest_c + SMALL_PACKAGE_K_W * part.watts > part.limit_c
                })
            })
        };
        if is_over(1.0 - UNSURE) {
            LoopVerdict::Bad
        } else if is_over(1.0 + UNSURE) {
            LoopVerdict::Risky
        } else if !self.report.unknown.is_empty() || in_doubt() {
            LoopVerdict::Open
        } else {
            LoopVerdict::Good
        }
    }
}

impl HeatInTime {
    fn explain(&mut self, of: &BoardHeat) {
        let Some(p) = self.places.first() else {
            return;
        };
        let name = match (p.is_track, p.is_inside) {
            (true, _) => format!("A track of {}", p.name),
            (_, true) => p.name.clone(),
            _ => format!("The board under {}", p.name),
        };
        let load = match (self.pulse.on_s, self.pulse.period_s) {
            (None, _) => "under constant load".to_string(),
            (Some(on), None) => format!("after one pulse of {}", say(on)),
            (Some(on), Some(period)) => {
                format!("with pulses of {} every {}", say(on), say(period))
            }
        };
        self.headline = match (self.pulse.on_s, p.limit_after_s) {
            (None, Some(t)) => {
                format!("{name} reaches {:.0} °C after about {}", p.limit_c, say(t))
            }
            _ => format!("{name} peaks at about {:.0} °C {load}", p.highest_c),
        };
        let mut because = Vec::new();
        let part = of.report.parts.iter().find(|k| k.part == p.name);
        if let Some(part) = part.filter(|_| !p.is_track) {
            because.push(format!("It dissipates {} while on.", watts(part.watts)));
        }
        because.push(match (self.pulse.on_s, p.limit_after_s) {
            (Some(_), Some(t)) => {
                format!(
                    "Under constant load it would reach {:.0} °C after about {}.",
                    p.limit_c,
                    say(t)
                )
            }
            (None, Some(_)) => p.limit_earliest_s.map_or(String::new(), |t| {
                format!("{} at the earliest, within the expected error.", say(t))
            }),
            _ => p.settles_s.map_or(String::new(), |t| {
                format!(
                    "Under constant load it settles at {:.0} °C, nine tenths of the rise after {}.",
                    p.settled_c,
                    say(t)
                )
            }),
        });
        if !of.report.unknown.is_empty() {
            let unknown = super::name_some(&of.report.unknown);
            because.push(format!("Not included, dissipation not known: {unknown}."));
        }
        if !self.not_followed.is_empty() {
            let free = super::name_some(&self.not_followed);
            because.push(format!("Not followed, off the board: {free}."));
        }
        because.retain(|b| !b.is_empty());
        self.because = because.join(" ");
    }
}
