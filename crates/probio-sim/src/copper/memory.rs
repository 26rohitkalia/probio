//! The nets between a controller and a memory as one group: byte lanes with their strobes, addresses with their
//! clock, how late each arrives, and what that leaves of a bit when data are written.
//!
//! The figures a memory asks for are those of the DDR3 and DDR4 data sheets of Samsung and `GigaDevice`.

use std::cell::{Cell, RefCell};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use probio_core::NetId;
use probio_kicad::layout::BoardLayout;
use probio_kicad::{figure, is_fitted, About, Assumptions, SchematicDocument};
use serde::{Deserialize, Serialize};

use super::crosstalk::cells_of;
use super::holes::{crossings, laminate};
use super::pairs::Board;
use super::route::{route_to, Route};
use super::switching::LoopVerdict;
use super::waveform::{Bits, Study, Wave};
use super::{BoardCopper, STOPPED};
use crate::ibis::Corner;

const LIGHT_MM_NS: f64 = 299.792_458;
/// A track is looked at this often.
const PITCH_MM: f64 = 1.0;
/// Fewer data nets are no memory bus.
const LEAST_BITS: usize = 8;
/// A row of bits that has every pattern of seven, after some that let the line start.
const PATTERN: usize = 127;
const BEFORE: usize = 8;
/// Points that are kept of one bit in the eye.
const POINTS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    Ddr3,
    Ddr3l,
    Ddr4,
    /// Lanes and delays are solved, but no figures are known.
    Other,
}

/// What a memory asks for at one rate.
#[derive(Debug, Clone, Copy)]
struct Asks {
    /// ps before and after the strobe, from the reference level.
    data: [f64; 2],
    address: [f64; 2],
    /// Beyond the reference level that a bit has to be, in V.
    level: f64,
}

impl MemoryKind {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ddr3 => "DDR3",
            Self::Ddr3l => "DDR3L",
            Self::Ddr4 => "DDR4",
            Self::Other => "Not DDR3 or DDR4",
        }
    }

    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        [Self::Ddr3, Self::Ddr3l, Self::Ddr4, Self::Other]
            .into_iter()
            .find(|k| k.key() == name)
    }

    const fn key(self) -> &'static str {
        match self {
            Self::Ddr3 => "ddr3",
            Self::Ddr3l => "ddr3l",
            Self::Ddr4 => "ddr4",
            Self::Other => "other",
        }
    }

    const fn volts(self) -> f64 {
        match self {
            Self::Ddr3 => 1.5,
            Self::Ddr3l => 1.35,
            Self::Ddr4 | Self::Other => 1.2,
        }
    }

    const fn usual_rate(self) -> f64 {
        match self {
            Self::Ddr4 => 2400.0,
            _ => 1600.0,
        }
    }

    /// Resistor in the memory, and what it pulls to as a share of the supply.
    const fn ends(self) -> [f64; 2] {
        match self {
            Self::Ddr4 => [48.0, 1.0],
            _ => [60.0, 0.5],
        }
    }

    /// Ohms and rise time from 10 to 90 % of a controller without a file.
    const fn driver(self) -> [f64; 2] {
        match self {
            Self::Ddr4 => [34.0, 0.15e-9],
            _ => [40.0, 0.3e-9],
        }
    }

    /// The most that a data pin of the memory may have.
    fn farad(self, rate: f64) -> f64 {
        let most = match self {
            Self::Ddr4 if rate <= 2134.0 => 1.4,
            Self::Ddr4 => 1.15,
            _ if rate <= 801.0 => 3.0,
            _ if rate <= 1067.0 => 2.7,
            _ if rate <= 1334.0 => 2.5,
            _ => 2.3,
        };
        most * 1e-12
    }

    /// None if no figures are known for the rate. Those of the next faster grade count in between.
    fn asks(self, rate: f64) -> Option<Asks> {
        // The data sheets count the time of DDR3 from levels beyond the reference, at 1 V/ns, and correct it for other
        // slopes. From the reference itself it is the same for each slope.
        let ddr3 = |base: [f64; 2], address: [f64; 2], ac: f64, address_ac: f64| Asks {
            data: [base[0] + ac, base[1] + 100.0],
            address: [address[0] + address_ac, address[1] + 100.0],
            level: ac * 1e-3,
        };
        // DDR4 has a box around the reference that no bit may enter.
        let ddr4 = |share: f64, address: f64, high: f64| {
            let half = share / 2.0 * 1e6 / rate;
            Asks {
                data: [half; 2],
                address: [address; 2],
                level: high / 2.0 * 1e-3,
            }
        };
        let up_to = |limit: f64| rate <= limit * 1.001;
        match self {
            Self::Ddr3 | Self::Ddr3l => Some(match () {
                () if up_to(800.0) => ddr3([75.0, 150.0], [200.0, 275.0], 175.0, 175.0),
                () if up_to(1066.7) => ddr3([25.0, 100.0], [125.0, 200.0], 175.0, 175.0),
                () if up_to(1333.4) => ddr3([30.0, 65.0], [65.0, 140.0], 150.0, 175.0),
                () if up_to(1600.0) => ddr3([10.0, 45.0], [45.0, 120.0], 150.0, 175.0),
                () => return None,
            }),
            Self::Ddr4 => Some(match () {
                () if up_to(1600.0) => ddr4(0.2, 215.0, 186.0),
                () if up_to(1866.7) => ddr4(0.2, 200.0, 186.0),
                () if up_to(2133.4) => ddr4(0.2, 180.0, 186.0),
                () if up_to(2400.0) => ddr4(0.2, 162.0, 160.0),
                () if up_to(2666.7) => ddr4(0.22, 145.0, 150.0),
                () => return None,
            }),
            Self::Other => None,
        }
    }

    /// Half of the height of the box that no bit may enter, in V.
    fn box_v(self, rate: f64) -> f64 {
        match self {
            Self::Ddr4 if rate <= 2134.0 => 0.068,
            Self::Ddr4 if rate <= 2400.0 => 0.065,
            Self::Ddr4 => 0.060,
            _ => 0.0,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MemoryQuestion {
    /// The memory, or the one that `net` belongs to, or the first.
    pub part: Option<String>,
    /// Whose eye is shown. The one with the least margin if none is given.
    pub net: Option<String>,
    #[serde(skip)]
    pub given: Assumptions,
}

/// One net of a group.
#[derive(Debug, Clone, Serialize)]
pub struct Bit {
    pub net: String,
    /// `DQ3`, without what all nets of the group share.
    pub name: String,
    /// From the controller to the memory. None if the tracks do not lead there.
    pub ps: Option<f64>,
    /// After the strobe or the clock, in ps.
    pub late_ps: Option<f64>,
    pub mm: f64,
    pub vias: usize,
    /// Track to add to arrive with the last of the lane, in mm.
    pub add_mm: Option<f64>,
    /// What is left before and after the strobe, in ps.
    pub margin_ps: Option<[f64; 2]>,
}

impl Bit {
    fn least(&self) -> Option<f64> {
        self.margin_ps.map(|m| m[0].min(m[1]))
    }
}

/// Nets that are taken over by one strobe or clock.
#[derive(Debug, Clone, Serialize)]
pub struct Lane {
    pub name: String,
    /// Both halves of the strobe or the clock.
    pub strobe: Vec<Bit>,
    /// The strobe, as the mean of its halves.
    pub strobe_ps: Option<f64>,
    /// Between the halves, in ps.
    pub strobe_skew_ps: Option<f64>,
    /// Strobe after clock, in ps.
    pub after_clock_ps: Option<f64>,
    /// Between the first and the last of its nets, in ps.
    pub spread_ps: Option<f64>,
    pub bits: Vec<Bit>,
}

/// All bits of a net over each other, around the strobe.
#[derive(Debug, Clone, Serialize)]
pub struct Eye {
    pub net: String,
    pub name: String,
    /// ns from the strobe, V.
    pub traces: Vec<Vec<[f64; 2]>>,
    /// Corners of what has to stay clear, ns and V.
    pub clear: [[f64; 2]; 2],
    pub reference_v: f64,
    pub corner: Corner,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemoryReport {
    /// The net whose eye is shown.
    pub net: String,
    pub verdict: LoopVerdict,
    pub headline: String,
    pub because: String,
    pub todo: String,
    pub controller: String,
    pub memory: String,
    /// Every memory on the board, with its controller.
    pub groups: Vec<[String; 2]>,
    pub kind: MemoryKind,
    pub kind_name: &'static str,
    pub is_kind_guess: bool,
    pub rate: f64,
    pub is_rate_guess: bool,
    /// Length of a bit, in ps.
    pub ui_ps: f64,
    pub odt_ohm: f64,
    pub is_odt_guess: bool,
    pub strobe_error_ps: Option<f64>,
    /// Whether controller and memory are described by their IBIS files.
    pub has_files: [bool; 2],
    /// Of the pins of the controller, if its file has several, with what the file says about them.
    pub models: Vec<[String; 2]>,
    pub is_unchosen: bool,
    pub lanes: Vec<Lane>,
    /// Addresses and commands of each clock.
    pub address: Vec<Lane>,
    pub eye: Option<Eye>,
    pub notes: Vec<String>,
}

/// What a net is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Role {
    Data(usize),
    Mask(usize),
    /// Lane and half.
    Strobe(usize, usize),
    Clock(usize, usize),
    Address,
}

/// A net name in its parts: what it is, and what is left of the name, which is the same for all of a channel.
fn role_of(net: &str) -> Option<(Role, String, String)> {
    let last = net.rsplit('/').next().unwrap_or(net);
    let plain: String = last
        .chars()
        .filter(|c| !"~{}".contains(*c))
        .collect::<String>()
        .to_ascii_uppercase();
    let letters: Vec<char> = channel_last(&plain);
    let starts = (0..letters.len()).filter(|&i| i == 0 || !letters[i - 1].is_ascii_alphanumeric());
    // From its last word on, since a channel often is named first.
    let mut found = None;
    for from in starts {
        let word: String = letters[from..].iter().collect();
        if let Some((role, used)) = word_role(&word) {
            let left: String = letters[..from]
                .iter()
                .chain(&letters[from + used..])
                .collect();
            let name = word[..used].trim_matches('_').to_string();
            // Data and strobes say more than an A or a clock.
            let weight = |r: &Role| !matches!(r, Role::Address | Role::Clock(..));
            if found.as_ref().map_or(true, |f: &(Role, String, String)| {
                weight(&role) || !weight(&f.0)
            }) {
                found = Some((role, name, left.trim_matches('_').to_string()));
            }
        }
    }
    found
}

/// The letter of a channel that stands inside of a name, `CK_A_P` or `CA0A`, put at its end: `CK_P_A`, `CA0_A`.
fn channel_last(name: &str) -> Vec<char> {
    let mut all: Vec<char> = name.chars().collect();
    let count = all.len();
    let is_channel = |c: char| matches!(c, 'A' | 'B');
    if count > 3
        && all[count - 2] == '_'
        && all[count - 4] == '_'
        && is_channel(all[count - 3])
        && !is_channel(all[count - 1])
    {
        all.swap(count - 3, count - 1);
    } else if count > 2 && is_channel(all[count - 1]) && all[count - 2].is_ascii_digit() {
        all.insert(count - 1, '_');
    }
    all
}

/// Digits at the start, with the characters they take. `_` may be before them.
fn number(text: &str) -> Option<(usize, usize)> {
    let skipped = usize::from(text.starts_with('_'));
    let digits: String = text[skipped..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    Some((digits.parse().ok()?, skipped + digits.len()))
}

/// Which half of a pair the end of a name says, with the characters it takes.
fn half(text: &str) -> Option<(usize, usize)> {
    [
        ("_P", 0),
        ("_N", 1),
        ("_T", 0),
        ("_C", 1),
        ("P", 0),
        ("N", 1),
        ("+", 0),
        ("-", 1),
        ("T", 0),
        ("C", 1),
        ("#", 1),
    ]
    .into_iter()
    .find(|(end, _)| {
        text.strip_prefix(end)
            .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric()))
    })
    .map(|(end, half)| (half, end.len()))
}

/// The role of a name that starts here, and how much of it says so.
fn word_role(word: &str) -> Option<(Role, usize)> {
    let is_over = |at: usize| !word[at..].starts_with(|c: char| c.is_ascii_alphanumeric());
    for (start, lane) in [
        ("UDQS", Some(1)),
        ("LDQS", Some(0)),
        ("DQS", None),
        ("DQ_S", None),
    ] {
        let Some(rest) = word.strip_prefix(start) else {
            continue;
        };
        let (lane, a) = match lane {
            Some(l) => (l, 0),
            None => number(rest).unwrap_or((0, 0)),
        };
        let used = start.len() + a;
        // Without a word for the half it is the upper one.
        let (which, b) = half(&word[used..]).unwrap_or((0, 0));
        return is_over(used + b).then_some((Role::Strobe(lane, which), used + b));
    }
    for start in ["DQM", "DM", "DBI"] {
        if let Some((lane, a)) = word.strip_prefix(start).and_then(number) {
            return is_over(start.len() + a).then_some((Role::Mask(lane), start.len() + a));
        }
    }
    for (start, lane) in [("UDM", 1), ("LDM", 0)] {
        if word.starts_with(start) && is_over(start.len()) {
            return Some((Role::Mask(lane), start.len()));
        }
    }
    if let Some((bit, a)) = word.strip_prefix("DQ").and_then(number) {
        return is_over(2 + a).then_some((Role::Data(bit), 2 + a));
    }
    for start in ["CLK", "CK"] {
        if let Some(rest) = word.strip_prefix(start) {
            let (which, a) = number(rest).unwrap_or((0, 0));
            let used = start.len() + a;
            if let Some((side, b)) = half(&word[used..]) {
                return Some((Role::Clock(which, side), used + b));
            }
        }
    }
    for start in ["CKE", "CS", "ODT", "BA", "BG", "CA", "A"] {
        if let Some((_, a)) = word.strip_prefix(start).and_then(number) {
            if is_over(start.len() + a) {
                return Some((Role::Address, start.len() + a));
            }
        }
    }
    // Low when they act, which some names say at their end.
    for start in ["CKE", "CS", "ODT", "RAS", "CAS", "WE", "ACT", "PAR"] {
        if let Some(rest) = word.strip_prefix(start) {
            let end = ["_N", "N", "#", "_B"].iter().find(|e| rest.starts_with(*e));
            let used = start.len() + end.map_or(0, |e| e.len());
            for used in [used, start.len()] {
                if is_over(used) {
                    return Some((Role::Address, used));
                }
            }
        }
    }
    None
}

struct Net {
    id: NetId,
    name: String,
    role: Role,
    short: String,
    /// What is left of its name.
    channel: String,
}

/// A controller and a memory with the nets between them.
struct Group {
    controller: String,
    memory: String,
    nets: Vec<Net>,
}

fn is_connector(part: &str) -> bool {
    let letters: String = part.chars().take_while(char::is_ascii_alphabetic).collect();
    ["J", "P", "CN", "CON", "X"].contains(&&*letters)
}

/// Memories and their controllers, from which nets they share.
fn groups(doc: &SchematicDocument, board: &Board) -> Vec<Group> {
    let mut on_part: BTreeMap<&str, Vec<(NetId, Role)>> = BTreeMap::new();
    let mut roles = BTreeMap::new();
    for net in &doc.nets {
        let Some(found) = role_of(&net.name).filter(|_| board.places.contains_key(&net.id.0))
        else {
            continue;
        };
        for comp in board.parts_on(net.id) {
            if is_fitted(comp) {
                let all = on_part.entry(&comp.part).or_default();
                if !all.iter().any(|n| n.0 == net.id) {
                    all.push((net.id, found.0));
                }
            }
        }
        // Behind a resistor in the way it is the same line.
        roles.insert(net.id, (net.name.clone(), found));
    }
    let count =
        |nets: &[(NetId, Role)], f: fn(&Role) -> bool| nets.iter().filter(|n| f(&n.1)).count();
    let is_data = |r: &Role| matches!(r, Role::Data(_));
    let is_strobe = |r: &Role| matches!(r, Role::Strobe(..));
    let able: Vec<(&str, usize)> = on_part
        .iter()
        .filter(|(_, nets)| count(nets, is_data) >= LEAST_BITS && count(nets, is_strobe) > 0)
        .map(|(part, nets)| (*part, count(nets, is_data)))
        .collect();
    let pads = |part: &str| {
        let all = &board.copper.layout.pads;
        all.iter().filter(|p| p.reference == part).count()
    };
    // More data, then no connector, then more pads. The first by name if there is no difference.
    let weight = |(part, data): (&'_ str, usize)| {
        let name = Reverse(part.to_string());
        (data, !is_connector(part), pads(part), name)
    };
    let mut out = Vec::new();
    for &(memory, data) in &able {
        let own: BTreeSet<NetId> = on_part[memory].iter().map(|n| n.0).collect();
        let controller = able
            .iter()
            .filter(|c| c.0 != memory && weight(**c) > weight((memory, data)))
            .map(|c| {
                let shared = on_part[c.0]
                    .iter()
                    .filter(|n| own.contains(&n.0) && is_data(&n.1))
                    .count();
                (shared, weight(*c), c.0)
            })
            .max()
            .filter(|c| c.0 >= LEAST_BITS);
        let Some((_, _, controller)) = controller else {
            continue;
        };
        let nets = on_part[controller]
            .iter()
            .filter(|n| own.contains(&n.0))
            .map(|(id, _)| {
                let (name, (role, short, channel)) = roles[id].clone();
                Net {
                    id: *id,
                    name,
                    role,
                    short,
                    channel,
                }
            })
            .collect();
        out.push(Group {
            controller: controller.to_string(),
            memory: memory.to_string(),
            nets,
        });
    }
    out
}

/// Millimetres through the board, and changes of layer.
fn through(layout: &BoardLayout, way: &Route) -> (f64, usize) {
    let all = crossings(layout, way);
    let depth = |l: usize| layout.layers[l].depth_mm;
    let mm = all
        .iter()
        .map(|c| (depth(c.layers[0]) - depth(c.layers[1])).abs())
        .sum();
    (mm, all.len())
}

/// Letters first and then the number, so that A2 comes before A10.
fn natural(name: &str) -> (String, usize) {
    let letters = name.trim_end_matches(|c: char| c.is_ascii_digit());
    (
        letters.to_string(),
        name[letters.len()..].parse().unwrap_or(0),
    )
}

struct Timed {
    ps: f64,
    /// Of its tracks.
    mm_in_ps: f64,
    mm: f64,
    vias: usize,
}

/// How long a signal is on its way between two parts, with its vias and what the footprints say of the packages.
fn delay(board: &Board, net: NetId, from: &str, to: &str) -> Option<Timed> {
    let layout = &board.copper.layout;
    let at = *board.places.get(&net.0)?;
    let (first, last) = (board.pads(at, from), board.pads(at, to));
    let way = route_to(layout, at, &first, &last)?;
    if !first.contains(&way.ends[0]) || !last.contains(&way.ends[1]) {
        return None;
    }
    let inside = LIGHT_MM_NS / laminate(layout).permittivity.sqrt();
    let mm = way.mm();
    let pitch = PITCH_MM.min(mm.max(0.01) / 4.0);
    let cells = cells_of(&way, pitch);
    #[allow(clippy::cast_precision_loss)]
    let each = mm / cells.len().max(1) as f64;
    let on_board: f64 = cells
        .iter()
        .map(|(track, at)| each / board.slicer.speed(&layout.tracks[*track], *at))
        .sum();
    let (deep, vias) = through(layout, &way);
    let packages: f64 = way.ends.iter().map(|&p| layout.pads[p].die_mm).sum();
    Some(Timed {
        ps: (on_board + (deep + packages) / inside) * 1e3,
        mm_in_ps: mm / (on_board * 1e3).max(1e-9),
        mm: mm + deep,
        vias,
    })
}

/// What kind of memory this is, from every name that could say so.
fn guess(doc: &SchematicDocument, group: &Group) -> MemoryKind {
    let is_short = group
        .nets
        .iter()
        .any(|n| n.short.starts_with("CA") && n.short != "CAS");
    if is_short {
        return MemoryKind::Other;
    }
    let mut words = String::new();
    for c in &doc.components {
        if c.part == group.memory || c.part == group.controller {
            words += &format!("{} {} ", c.value, c.lib_id).to_ascii_uppercase();
        }
    }
    for n in &group.nets {
        words += &n.name.to_ascii_uppercase();
        words.push(' ');
    }
    let has = |all: &[&str]| all.iter().any(|w| words.contains(w));
    if has(&["LPDDR", "DDR5", "DDR2", "MT53", "MT62", "MT60"]) {
        MemoryKind::Other
    } else if has(&["DDR4", "MT40", "K4A", "H5AN", "IS43QR", "GDQ2"]) {
        MemoryKind::Ddr4
    } else if has(&["DDR3L", "MT41K", "H5TC", "IS43TR16256AL"]) {
        MemoryKind::Ddr3l
    } else if has(&["DDR3", "MT41", "K4B", "H5TQ", "IS43TR"]) {
        MemoryKind::Ddr3
    } else if group.nets.iter().any(|n| n.short.starts_with("BG")) {
        MemoryKind::Ddr4
    } else {
        MemoryKind::Ddr3
    }
}

/// Bits of a shift register that has every pattern of seven.
fn pattern() -> Vec<bool> {
    let mut state = 0x7f_u32;
    let mut out: Vec<bool> = (0..BEFORE).map(|k| k % 2 == 1).collect();
    out.extend((0..PATTERN).map(|_| {
        let bit = ((state >> 6) ^ (state >> 5)) & 1;
        state = (state << 1 | bit) & 0x7f;
        bit == 1
    }));
    out
}

/// How a wave stands against its bits.
struct Read {
    /// Where bits begin at the receiver, in ns after they do at the driver.
    middle: f64,
    /// From there to where the last bit has arrived, and from the first that leaves to the next begin, in ns.
    late: f64,
    early: f64,
    reference: f64,
    /// Least distance from the reference at the strobe, in V.
    level: f64,
}

/// `away` from the reference a bit has to be. `strobe` is where it is read, after the middle of the bit, in ns.
fn read(
    wave: &Wave,
    bits: &[bool],
    ui: f64,
    away: f64,
    fixed: Option<f64>,
    strobe: f64,
) -> Option<Read> {
    let v = &wave.volts;
    let at = |ns: f64| wave.at(ns);
    #[allow(clippy::cast_precision_loss)]
    let begin = |k: usize| k as f64 * ui;
    // A receiver that finds its own reference takes the middle between what stands still.
    let reference = fixed.unwrap_or_else(|| {
        let (low, high) = v[v.len() / 8..]
            .iter()
            .fold((f64::MAX, f64::MIN), |m, x| (m.0.min(*x), m.1.max(*x)));
        let of = |up: bool| {
            let all: Vec<f64> = v[v.len() / 8..]
                .iter()
                .copied()
                .filter(|x| (*x > (low + high) / 2.0) == up)
                .collect();
            #[allow(clippy::cast_precision_loss)]
            let count = all.len().max(1) as f64;
            all.iter().sum::<f64>() / count
        };
        (of(false) + of(true)) / 2.0
    });
    let turns: Vec<usize> = (BEFORE..bits.len())
        .filter(|&k| bits[k] != bits[k - 1])
        .collect();
    // The first passage of the reference after each change.
    let passes = |k: usize| -> Option<f64> {
        let up = bits[k];
        let mut t = begin(k);
        while t < begin(k) + 40.0 * ui {
            let next = t + wave.step_ns;
            let (a, b) = (at(t) - reference, at(next) - reference);
            if (a < 0.0) == up && (b >= 0.0) == up && (a - b).abs() > 1e-12 {
                return Some(t + wave.step_ns * a / (a - b) - begin(k));
            }
            t = next;
        }
        None
    };
    // Which change a passage belongs to is only sure for one after a long pause. The rest is around it.
    let calm = turns
        .iter()
        .copied()
        .filter(|&k| k >= 6 && (k - 6..k - 1).all(|j| bits[j] == bits[j + 1]))
        .find_map(passes)?;
    let mut middle = calm;
    let mut seen: Vec<f64> = Vec::new();
    for &k in &turns {
        // Whether the wave is on the right side is asked around where it should turn.
        let from = begin(k) + calm - ui / 2.0;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let count = (ui / wave.step_ns).round() as usize;
        #[allow(clippy::cast_precision_loss)]
        let turn = (0..count).find_map(|i| {
            let t = from + i as f64 * wave.step_ns;
            let (a, b) = (at(t) - reference, at(t + wave.step_ns) - reference);
            ((b >= 0.0) != (a >= 0.0)).then(|| t + wave.step_ns * a / (a - b) - begin(k))
        })?;
        seen.push(turn);
    }
    if !seen.is_empty() {
        #[allow(clippy::cast_precision_loss)]
        let count = seen.len() as f64;
        middle = seen.iter().sum::<f64>() / count;
    }
    // Every bit from its middle to both sides, until it is no longer far enough on its side.
    let (mut late, mut early, mut level) = (f64::MIN, f64::MIN, f64::MAX);
    for (k, &bit) in bits.iter().enumerate().take(bits.len() - 1).skip(BEFORE) {
        let side = if bit { 1.0 } else { -1.0 };
        let begins = begin(k) + middle;
        let beyond = |t: f64| (at(t) - reference) * side;
        level = level.min(beyond(begins + ui / 2.0 + strobe));
        let centre = begins + ui / 2.0;
        if beyond(centre) <= away {
            return Some(Read {
                middle,
                late: ui / 2.0,
                early: ui / 2.0,
                reference,
                level,
            });
        }
        let walk = |way: f64| {
            let mut t = centre;
            while (t - centre).abs() < ui && beyond(t + way * wave.step_ns) > away {
                t += way * wave.step_ns;
            }
            // Between two steps.
            let (a, b) = (beyond(t), beyond(t + way * wave.step_ns));
            let part = if a > b {
                ((a - away) / (a - b)).clamp(0.0, 1.0)
            } else {
                1.0
            };
            t + way * wave.step_ns * part
        };
        late = late.max(walk(-1.0) - begins);
        early = early.max(begins + ui - walk(1.0));
    }
    Some(Read {
        middle,
        late,
        early,
        reference,
        level,
    })
}

/// All bits over each other, from one half of a bit before the strobe to one after.
fn eye(wave: &Wave, found: &Read, bits: &[bool], ui: f64, strobe: f64) -> Vec<Vec<[f64; 2]>> {
    (BEFORE..bits.len() - 1)
        .map(|k| {
            #[allow(clippy::cast_precision_loss)]
            let middle = k as f64 * ui + found.middle + ui / 2.0 + strobe;
            (0..=2 * POINTS)
                .map(|i| {
                    #[allow(clippy::cast_precision_loss)]
                    let t = (i as f64 / POINTS as f64 - 1.0) * ui;
                    [t, wave.at(middle + t)]
                })
                .collect()
        })
        .collect()
}

/// # Errors
/// If the board has no memory, or the one that is asked for is none.
pub fn judge(
    doc: &SchematicDocument,
    copper: &BoardCopper,
    question: &MemoryQuestion,
) -> Result<MemoryReport, String> {
    judge_while(doc, copper, question, &mut |_| true)
}

/// The same, asking at each net whether to go on, with the share that is done.
///
/// # Errors
/// As `judge`, and if it was told to stop.
#[allow(clippy::too_many_lines)]
pub fn judge_while(
    doc: &SchematicDocument,
    copper: &BoardCopper,
    question: &MemoryQuestion,
    go_on: &mut dyn FnMut(f64) -> bool,
) -> Result<MemoryReport, String> {
    let board = Board::new(doc, copper);
    let all = groups(doc, &board);
    let pairs: Vec<[String; 2]> = all
        .iter()
        .map(|g| [g.memory.clone(), g.controller.clone()])
        .collect();
    if all.is_empty() {
        return Err(
            "No memory bus is on the board. It is found by nets such as DQ0 to DQ7 and DQS0 between two parts".into(),
        );
    }
    let holds = |g: &Group, net: &str| g.nets.iter().any(|n| n.name == net);
    let group = match (&question.part, &question.net) {
        (Some(part), _) => all
            .iter()
            .find(|g| g.memory == *part)
            .ok_or_else(|| format!("{part} is no memory with a controller on this board"))?,
        (None, Some(net)) => all
            .iter()
            .find(|g| holds(g, net))
            .ok_or_else(|| format!("{net} belongs to no memory"))?,
        _ => &all[0],
    };
    let about = About::Part(&group.memory);
    let given = &question.given;
    let said = given
        .text(about, figure::MEMORY_KIND)
        .and_then(MemoryKind::named);
    let kind = said.unwrap_or_else(|| guess(doc, group));
    let said_rate = given.number(about, figure::MEMORY_RATE);
    let rate = said_rate.unwrap_or(kind.usual_rate());
    let ui_ps = 1e6 / rate;
    let said_odt = given.number(about, figure::ODT_OHMS);
    let ends = [said_odt.unwrap_or(kind.ends()[0]), kind.ends()[1]];
    let error_ps = given
        .number(about, figure::STROBE_ERROR_SECONDS)
        .map(|s| s * 1e12);
    let asks = kind.asks(rate);

    let mut notes = Vec::new();
    let is_data = |r: &Role| matches!(r, Role::Data(_) | Role::Mask(_));
    let solved = group.nets.iter().filter(|n| is_data(&n.role)).count();
    let total = group.nets.len() + if asks.is_some() { solved } else { 0 };
    let (done, is_stopped, go_on) = (Cell::new(0_usize), Cell::new(false), RefCell::new(go_on));
    let next = || {
        done.set(done.get() + 1);
        #[allow(clippy::cast_precision_loss)]
        let share = done.get() as f64 / total.max(1) as f64;
        is_stopped.set(is_stopped.get() || !(go_on.borrow_mut())(share));
        !is_stopped.get()
    };
    let bit = |n: &Net| {
        let t = next()
            .then(|| delay(&board, n.id, &group.controller, &group.memory))
            .flatten();
        Bit {
            net: n.name.clone(),
            name: n.short.clone(),
            ps: t.as_ref().map(|t| t.ps),
            late_ps: None,
            mm: t.as_ref().map_or(0.0, |t| t.mm),
            vias: t.as_ref().map_or(0, |t| t.vias),
            add_mm: t.map(|t| t.mm_in_ps),
            margin_ps: None,
        }
    };
    // Lanes, by channel and number.
    let mut channels: Vec<&str> = group
        .nets
        .iter()
        .filter(|n| matches!(n.role, Role::Strobe(..)))
        .map(|n| n.channel.as_str())
        .collect();
    channels.sort_unstable();
    channels.dedup();
    // Names that differ between data and strobes still belong together if there is one channel only.
    let is_one = channels.len() == 1;
    let same = |a: &Net, channel: &str| is_one || a.channel == channel;
    let mut lanes: Vec<Lane> = Vec::new();
    let mut of_channel: Vec<&str> = Vec::new();
    let mut placed: BTreeSet<NetId> = BTreeSet::new();
    for channel in &channels {
        let numbers: BTreeSet<usize> = group
            .nets
            .iter()
            .filter(|n| same(n, channel))
            .filter_map(|n| match n.role {
                Role::Strobe(lane, _) => Some(lane),
                _ => None,
            })
            .collect();
        let bits_of = |f: &dyn Fn(&Role) -> bool, placed: &mut BTreeSet<NetId>| -> Vec<Bit> {
            let mut found: Vec<&Net> = group
                .nets
                .iter()
                .filter(|n| same(n, channel) && f(&n.role))
                .collect();
            found.sort_by_key(|n| n.role);
            placed.extend(found.iter().map(|n| n.id));
            found.into_iter().map(bit).collect()
        };
        for &number in &numbers {
            let strobe = bits_of(
                &|r| matches!(r, Role::Strobe(l, _) if *l == number),
                &mut placed,
            );
            let bits = bits_of(
                &|r| match r {
                    Role::Data(b) => b / 8 == number,
                    Role::Mask(l) => *l == number,
                    _ => false,
                },
                &mut placed,
            );
            let name = match tell_apart(channel, &channels) {
                "" => format!("Lane {number}"),
                own => format!("{own} lane {number}"),
            };
            of_channel.push(*channel);
            lanes.push(lane(name, strobe, bits));
        }
    }
    // One clock of each channel, with the addresses that are named like it.
    let mut clocks: Vec<&Net> = group
        .nets
        .iter()
        .filter(|n| matches!(n.role, Role::Clock(..)))
        .collect();
    clocks.sort_by(|a, b| (&a.channel, a.role).cmp(&(&b.channel, b.role)));
    let mut timed: Vec<&str> = clocks.iter().map(|n| n.channel.as_str()).collect();
    timed.dedup();
    let mut address: Vec<Lane> = Vec::new();
    for channel in &timed {
        let of = |n: &&&Net| n.channel == *channel;
        let bits: Vec<Bit> = group
            .nets
            .iter()
            .filter(|n| n.role == Role::Address && (timed.len() == 1 || n.channel == *channel))
            .map(|n| {
                placed.insert(n.id);
                bit(n)
            })
            .collect();
        let name = match tell_apart(channel, &timed) {
            "" => "Address and control".to_string(),
            own => format!("{own} address and control"),
        };
        let strobe = clocks.iter().filter(of).take(2).map(|n| bit(n)).collect();
        address.push(lane(name, strobe, bits));
    }
    for (l, own) in lanes.iter_mut().zip(&of_channel) {
        let at = timed.iter().position(|c| c == own);
        let clock = address.get(at.unwrap_or(0));
        let clock = clock.filter(|_| at.is_some() || timed.len() == 1);
        l.after_clock_ps = l
            .strobe_ps
            .zip(clock.and_then(|c| c.strobe_ps))
            .map(|(s, c)| s - c);
    }
    for l in &mut address {
        l.bits.sort_by_key(|b| natural(&b.name));
    }
    address.retain(|l| !l.bits.is_empty());
    placed.extend(clocks.iter().map(|n| n.id));
    if is_stopped.get() {
        return Err(STOPPED.into());
    }
    let left: Vec<&str> = group
        .nets
        .iter()
        .filter(|n| !placed.contains(&n.id))
        .map(|n| n.short.as_str())
        .collect();
    if !left.is_empty() {
        notes.push(format!("No strobe was found for {}", left.join(", ")));
    }

    // Addresses are read once in a clock, which is two bits.
    if let Some(asks) = asks {
        for b in address.iter_mut().flat_map(|a| &mut a.bits) {
            b.margin_ps = b.late_ps.map(|late| {
                [
                    ui_ps - late - asks.address[0],
                    ui_ps + late - asks.address[1],
                ]
            });
        }
    }
    // Data as they are written, with every pattern of the bits before.
    let bits = pattern();
    let ui = ui_ps * 1e-3;
    let mut has_files = [false; 2];
    let mut models: Vec<[String; 2]> = Vec::new();
    let mut is_unchosen = false;
    let mut worst: Option<(f64, Eye, bool)> = None;
    let supply = kind.volts();
    if let Some(asks) = asks {
        for l in &mut lanes {
            for b in &mut l.bits {
                if !next() {
                    return Err(STOPPED.into());
                }
                let Some(late) = b.late_ps else { continue };
                let Ok(mut study) = Study::new(doc, &board, &b.net, given, Some(&group.controller))
                else {
                    continue;
                };
                let [from, to] = study.models(&group.memory);
                has_files =
                    [from, to].map(|m| m.is_some_and(|m| m.model.is_some() && m.problem.is_none()));
                if let Some(m) = from.filter(|m| m.choices.len() > models.len()) {
                    models.clone_from(&m.choices);
                }
                is_unchosen |= from.is_some_and(|m| m.is_unchosen);
                let corners: &[Corner] = if has_files[0] {
                    &Corner::ALL
                } else {
                    &[Corner::Typical]
                };
                for &corner in corners {
                    let of = Bits {
                        pattern: &bits,
                        ui_ns: ui,
                        supply,
                        usual: kind.driver(),
                        farad: kind.farad(rate),
                        ends,
                    };
                    let Some(wave) = study.bits(&of, &group.memory, corner) else {
                        continue;
                    };
                    let fixed = (kind != MemoryKind::Ddr4).then_some(wave.supply / 2.0);
                    let strobe = -late * 1e-3;
                    let Some(found) = read(&wave, &bits, ui, kind.box_v(rate), fixed, strobe)
                    else {
                        continue;
                    };
                    let error = error_ps.unwrap_or(0.0);
                    let mut margin = [
                        ui_ps / 2.0 - late - found.late * 1e3 - asks.data[0] - error,
                        ui_ps / 2.0 + late - found.early * 1e3 - asks.data[1] - error,
                    ];
                    if found.level < asks.level {
                        // It never is where it has to be.
                        margin = margin.map(|m| m.min(0.0));
                        let text = format!(
                            "{} stays {:.0} mV short of the level that the memory asks for",
                            b.name,
                            (asks.level - found.level) * 1e3
                        );
                        if !notes.contains(&text) {
                            notes.push(text);
                        }
                    }
                    let least = margin[0].min(margin[1]);
                    if b.least().map_or(true, |m| least < m) {
                        b.margin_ps = Some(margin);
                    }
                    let wanted = question.net.as_deref() == Some(b.net.as_str());
                    let is_better = worst.as_ref().map_or(true, |w| match (wanted, w.2) {
                        (true, false) => true,
                        (false, true) => false,
                        _ => least < w.0,
                    });
                    if is_better {
                        let high = kind.box_v(rate).max(asks.level);
                        let shown = Eye {
                            net: b.net.clone(),
                            name: b.name.clone(),
                            traces: eye(&wave, &found, &bits, ui, strobe),
                            clear: [
                                [-asks.data[0] * 1e-3, found.reference - high],
                                [asks.data[1] * 1e-3, found.reference + high],
                            ],
                            reference_v: found.reference,
                            corner,
                        };
                        worst = Some((least, shown, wanted));
                    }
                }
            }
        }
    }

    let lost: Vec<&str> = lanes
        .iter()
        .chain(&address)
        .flat_map(|l| l.strobe.iter().chain(&l.bits))
        .filter(|b| b.ps.is_none())
        .map(|b| b.name.as_str())
        .collect();
    if !lost.is_empty() {
        notes.push(format!(
            "No track leads from {} to {} on {}",
            group.controller,
            group.memory,
            lost.join(", ")
        ));
    }
    let by_margin = lanes
        .iter()
        .flat_map(|l| l.bits.iter().map(move |b| (l, b)))
        .filter_map(|(l, b)| Some((b.least()?, l, b)))
        .min_by(|a, b| a.0.total_cmp(&b.0));
    let by_delay = lanes
        .iter()
        .flat_map(|l| l.bits.iter().map(move |b| (l, b)))
        .filter_map(|(l, b)| Some((b.late_ps?.abs(), l, b)))
        .max_by(|a, b| a.0.total_cmp(&b.0));
    let signed = |v: f64| {
        format!(
            "{:.0} ps {}",
            v.abs(),
            if v < 0.0 { "before" } else { "after" }
        )
    };
    let headline = by_margin.as_ref().map_or_else(
        || {
            by_delay.as_ref().map_or_else(
                || "No data net is routed".to_string(),
                |(_, l, b)| {
                    format!(
                        "{} of {} arrives {} its strobe",
                        b.name,
                        l.name.to_lowercase(),
                        signed(b.late_ps.unwrap_or(0.0))
                    )
                },
            )
        },
        |(m, l, b)| {
            if *m > 0.0 {
                format!(
                    "Least margin {m:.0} ps, on {} of {}",
                    b.name,
                    l.name.to_lowercase()
                )
            } else {
                format!(
                    "No margin on {} of {}, {:.0} ps short",
                    b.name,
                    l.name.to_lowercase(),
                    -m
                )
            }
        },
    );
    let because = match (asks, &by_delay) {
        (None, _) => format!(
            "Requirements are known for DDR3 up to 1600 and DDR4 up to 2666 MT/s. Only delays are compared{}.",
            if kind == MemoryKind::Other { "" } else { " at this rate" }
        ),
        (Some(_), Some((_, l, b))) => format!(
            "A bit lasts {ui_ps:.0} ps. The largest mismatch is {} of {}, {} its strobe.",
            b.name,
            l.name.to_lowercase(),
            signed(b.late_ps.unwrap_or(0.0))
        ),
        _ => String::new(),
    };
    let todo = if asks.is_none() {
        String::new()
    } else if is_unchosen {
        format!(
            "Select the model that {} uses for its data pins. Its file offers {}.",
            group.controller,
            models.len()
        )
    } else if !has_files[0] {
        format!("Set the IBIS file of {}.", group.controller)
    } else if error_ps.is_none() {
        format!(
            "Set the timing error of {} between strobe and data, from its datasheet.",
            group.controller
        )
    } else {
        String::new()
    };
    notes.push("Not validated against a measured board. No verdict is given".into());
    if asks.is_some() {
        if !has_files[0] {
            notes.push(format!(
                "The controller is taken for {:.0} Ω with an edge of {:.0} ps",
                kind.driver()[0],
                kind.driver()[1] * 1e12
            ));
        }
        if error_ps.is_none() {
            notes.push("The timing error of the controller is not included".into());
        }
        notes.push("Writing only. Reading depends on the timing of the controller".into());
        notes.push("Crosstalk between the nets and noise on the supply are not included".into());
    }
    if copper
        .layout
        .pads
        .iter()
        .filter(|p| p.reference == group.controller)
        .all(|p| p.die_mm <= 0.0)
    {
        notes.push("Delays inside of the packages are not included. KiCad stores them as pad to die length".into());
    }
    let first = |l: &[Lane]| l.iter().flat_map(|l| &l.bits).next().map(|b| b.net.clone());
    let net = question
        .net
        .clone()
        .filter(|n| holds(group, n))
        .or_else(|| worst.as_ref().map(|w| w.1.net.clone()))
        .or_else(|| by_delay.as_ref().map(|d| d.2.net.clone()))
        .or_else(|| first(&lanes))
        .unwrap_or_default();
    Ok(MemoryReport {
        net,
        verdict: LoopVerdict::Open,
        headline,
        because,
        todo,
        controller: group.controller.clone(),
        memory: group.memory.clone(),
        groups: pairs,
        kind,
        kind_name: kind.name(),
        is_kind_guess: said.is_none(),
        rate,
        is_rate_guess: said_rate.is_none(),
        ui_ps,
        odt_ohm: ends[0],
        is_odt_guess: said_odt.is_none(),
        strobe_error_ps: error_ps,
        has_files,
        models,
        is_unchosen,
        lanes,
        address,
        eye: worst.map(|w| w.1),
        notes,
    })
}

/// What a channel is called next to the others, without what all of them begin with.
fn tell_apart<'a>(channel: &'a str, all: &[&str]) -> &'a str {
    if all.len() < 2 {
        return "";
    }
    let shared = (0..channel.len())
        .take_while(|&i| {
            channel.is_char_boundary(i + 1) && all.iter().all(|a| a.starts_with(&channel[..=i]))
        })
        .count();
    channel[shared..].trim_matches(|c: char| !c.is_ascii_alphanumeric())
}

fn lane(name: String, mut strobe: Vec<Bit>, mut bits: Vec<Bit>) -> Lane {
    let of: Vec<f64> = strobe.iter().filter_map(|b| b.ps).collect();
    #[allow(clippy::cast_precision_loss)]
    let strobe_ps = (!of.is_empty()).then(|| of.iter().sum::<f64>() / of.len() as f64);
    for b in &mut strobe {
        b.add_mm = None;
    }
    for b in &mut bits {
        b.late_ps = b.ps.zip(strobe_ps).map(|(b, s)| b - s);
    }
    let all: Vec<f64> = bits.iter().filter_map(|b| b.ps).collect();
    let last = all.iter().copied().chain(strobe_ps).fold(0.0, f64::max);
    for b in &mut bits {
        b.add_mm = b.ps.zip(b.add_mm).map(|(ps, mm)| (last - ps) * mm);
    }
    let spread = |all: &[f64]| {
        let (low, high) = all
            .iter()
            .fold((f64::MAX, f64::MIN), |m, v| (m.0.min(*v), m.1.max(*v)));
        (all.len() > 1).then_some(high - low)
    };
    Lane {
        name,
        strobe_skew_ps: spread(&of),
        strobe,
        strobe_ps,
        after_clock_ps: None,
        spread_ps: spread(&all),
        bits,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_say_what_a_net_is() {
        let role = |n: &str| role_of(n).map(|r| (r.0, r.2));
        let of = |r: Role, left: &str| Some((r, left.to_string()));
        assert_eq!(role("DDR3_DQ11"), of(Role::Data(11), "DDR3"));
        assert_eq!(role("DQ08_A"), of(Role::Data(8), "A"));
        assert_eq!(role("/DDR5 SODIMM/A.DQ31"), of(Role::Data(31), "A."));
        assert_eq!(role("DDR3_DQS1_N"), of(Role::Strobe(1, 1), "DDR3"));
        assert_eq!(role("DQ_S0_P"), of(Role::Strobe(0, 0), ""));
        assert_eq!(role("DDR_LDQS_N"), of(Role::Strobe(0, 1), "DDR"));
        assert_eq!(role("UDQS#"), of(Role::Strobe(1, 1), ""));
        assert_eq!(role("/DDR5 SODIMM/A.~{DM0}"), of(Role::Mask(0), "A."));
        assert_eq!(role("DDR3_CLK_P"), of(Role::Clock(0, 0), "DDR3"));
        assert_eq!(role("CK_A_N"), of(Role::Clock(0, 1), "A"));
        assert_eq!(role("CK_B_P"), of(Role::Clock(0, 0), "B"));
        assert_eq!(role("CA_0A"), of(Role::Address, "A"));
        for n in [
            "DDR3_A14", "DDR3_BA2", "DDR3_CAS", "DDR_WE_N", "CKE0_A", "DDR3_ODT",
        ] {
            assert_eq!(role(n).map(|r| r.0), Some(Role::Address), "{n}");
        }
        for n in [
            "VDDQ",
            "DDR3_VREF",
            "ADC0",
            "USB_DP",
            "DDR3_RESET",
            "CLKOUT",
            "DQSTROBE",
        ] {
            assert_eq!(role(n), None, "{n}");
        }
    }

    #[test]
    fn pattern_has_every_row_of_seven() {
        let bits = pattern();
        let rows: BTreeSet<Vec<bool>> = bits[BEFORE..]
            .iter()
            .chain(&bits[BEFORE..BEFORE + 6])
            .copied()
            .collect::<Vec<_>>()
            .windows(7)
            .map(<[bool]>::to_vec)
            .collect();
        assert_eq!(rows.len(), PATTERN);
    }
}
