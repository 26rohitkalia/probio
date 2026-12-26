//! Buses: which nets of one sheet are the nets of another, where a bus leads from the one to the other.
//!
//! On one sheet the wires of a bus are joined by their labels alone. Between sheets the bus says it, by a name
//! that stands for many: `D[0..7]`, `{SDA SCL}`, `SPI{SCK MOSI}` or `MEM{DDR}`, where `DDR` is an alias.

use std::collections::{BTreeMap, HashMap};

use crate::schematic::{LabelKind, NetLabel, SheetSymbol};
use crate::sexpr::SexP;

/// Buses drawn as one, with the names that are on them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Bus {
    pub labels: Vec<(String, LabelKind)>,
    /// Pins of sheet symbols, by the path of the sheet and their name.
    pub pins: Vec<(String, String)>,
}

/// Longest list of nets that one name stands for. What is longer is a slip of the pen.
const MOST: usize = 4096;

type Line = [(f64, f64); 2];

fn is_on((x, y): (f64, f64), [a, b]: Line) -> bool {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let long = dx.mul_add(dx, dy * dy);
    let at = if long > 0.0 {
        ((x - a.0).mul_add(dx, (y - a.1) * dy) / long).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (at.mul_add(dx, a.0) - x).hypot(at.mul_add(dy, a.1) - y) < 0.05
}

fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn union(parent: &mut [usize], a: usize, b: usize) {
    let (a, b) = (find(parent, a), find(parent, b));
    // The first stays, so that an order does not depend on what came later.
    parent[a.max(b)] = a.min(b);
}

/// The points of every bus of a sheet, line by line.
pub(crate) fn lines_of(root: &SexP) -> Vec<Vec<(f64, f64)>> {
    root.children_with_head("bus")
        .filter_map(|b| {
            let points: Vec<(f64, f64)> = b
                .find_child("pts")?
                .children_with_head("xy")
                .filter_map(|p| Some((p.f64_at(1)?, p.f64_at(2)?)))
                .collect();
            (points.len() > 1).then_some(points)
        })
        .collect()
}

/// The buses of one sheet.
pub(crate) fn buses_of(
    root: &SexP,
    labels: &[NetLabel],
    sheets: &[SheetSymbol],
    junctions: &[(f64, f64)],
) -> Vec<Bus> {
    let lines: Vec<Line> = lines_of(root)
        .iter()
        .flat_map(|p| p.windows(2).map(|w| [w[0], w[1]]).collect::<Vec<_>>())
        .collect();
    let named: Vec<&NetLabel> = labels.iter().filter(|l| is_bus_name(&l.name)).collect();
    let pins: Vec<_> = sheets
        .iter()
        .flat_map(|s| s.pins.iter().map(move |p| (s, p)))
        .filter(|(_, p)| is_bus_name(&p.name))
        .collect();
    if named.is_empty() && pins.is_empty() {
        return Vec::new();
    }
    // Lines, then labels, then pins of sheets, which may also touch each other without a line.
    let places: Vec<(f64, f64)> = named
        .iter()
        .map(|l| (l.x, l.y))
        .chain(pins.iter().map(|(_, p)| (p.x, p.y)))
        .collect();
    let mut parent: Vec<usize> = (0..lines.len() + places.len()).collect();
    for i in 0..lines.len() {
        for j in 0..lines.len() {
            if i != j && lines[i].iter().any(|&end| is_on(end, lines[j])) {
                union(&mut parent, i, j);
            }
        }
    }
    for &at in junctions {
        let on: Vec<usize> = (0..lines.len()).filter(|&i| is_on(at, lines[i])).collect();
        for w in on.windows(2) {
            union(&mut parent, w[0], w[1]);
        }
    }
    for (k, &at) in places.iter().enumerate() {
        for (i, line) in lines.iter().enumerate() {
            if is_on(at, *line) {
                union(&mut parent, i, lines.len() + k);
            }
        }
        for (j, &other) in places.iter().enumerate().take(k) {
            if (at.0 - other.0).hypot(at.1 - other.1) < 0.05 {
                union(&mut parent, lines.len() + j, lines.len() + k);
            }
        }
    }
    let mut out: BTreeMap<usize, Bus> = BTreeMap::new();
    for (k, l) in named.iter().enumerate() {
        let of = find(&mut parent, lines.len() + k);
        let bus = out.entry(of).or_default();
        bus.labels.push((l.name.clone(), l.kind));
    }
    for (k, (sheet, pin)) in pins.iter().enumerate() {
        let of = find(&mut parent, lines.len() + named.len() + k);
        let bus = out.entry(of).or_default();
        bus.pins.push((sheet.path.clone(), pin.name.clone()));
    }
    out.into_values().collect()
}

/// `(bus_alias "DDR" (members "DQ[0..7]" "CK"))` of a sheet.
pub(crate) fn aliases_of(root: &SexP) -> HashMap<String, Vec<String>> {
    root.children_with_head("bus_alias")
        .filter_map(|a| {
            let name = a.as_list()?.get(1)?.as_atom()?.to_string();
            let members = a.find_child("members")?.as_list()?.iter().skip(1);
            let all = members.filter_map(|m| m.as_atom().map(str::to_string));
            Some((name, all.collect()))
        })
        .collect()
}

/// `D[0..7]` as what is before and after the brackets, and the numbers.
fn row(name: &str) -> Option<(&str, &str, usize, usize)> {
    let open = name.find('[')?;
    let close = open + name[open..].find(']')?;
    let (from, to) = name[open + 1..close].split_once("..")?;
    Some((
        &name[..open],
        &name[close + 1..],
        from.trim().parse().ok()?,
        to.trim().parse().ok()?,
    ))
}

/// `MEM{DDR}` as its prefix and what is inside. Braces after `~`, `^` and `_` only change how text looks.
fn group(name: &str) -> Option<(&str, &str)> {
    let inside = name.strip_suffix('}')?;
    let open = inside
        .char_indices()
        .find(|&(i, c)| c == '{' && !inside[..i].ends_with(['~', '^', '_']))?
        .0;
    // The brace that closes it has to be the last one.
    let mut depth = 0;
    for (i, c) in name[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        if depth == 0 && open + i + 1 != name.len() {
            return None;
        }
    }
    Some((name[..open].trim(), &inside[open + 1..]))
}

pub(crate) fn is_bus_name(name: &str) -> bool {
    group(name).is_some() || row(name).is_some()
}

/// Every net a name stands for: what it has in common with the nets of the same bus elsewhere, and its name
/// on the sheet that the bus name is on.
pub(crate) fn nets_of(name: &str, aliases: &HashMap<String, Vec<String>>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some((prefix, inside)) = group(name) {
        members(inside, aliases, 0, &mut out);
        if !prefix.is_empty() {
            for (_, own) in &mut out {
                *own = format!("{prefix}.{own}");
            }
        }
    } else if let Some((before, after, from, to)) = row(name) {
        // Two rows go together by number, whatever their names.
        let all = from.min(to)..=from.max(to);
        out.extend(
            all.take(MOST)
                .map(|n| (format!("#{n}"), format!("{before}{n}{after}"))),
        );
    }
    out
}

fn members(
    inside: &str,
    aliases: &HashMap<String, Vec<String>>,
    depth: usize,
    out: &mut Vec<(String, String)>,
) {
    let mut open = 0_i32;
    let words = inside.split(|c: char| {
        match c {
            '{' => open += 1,
            '}' => open -= 1,
            _ => {}
        }
        c.is_whitespace() && open == 0
    });
    for word in words.filter(|w| !w.is_empty()) {
        if depth > 8 || out.len() > MOST {
            return;
        }
        if let Some(all) = aliases.get(word) {
            // A member may have a space in its name.
            for m in all {
                member(m, aliases, depth, out);
            }
        } else {
            member(word, aliases, depth, out);
        }
    }
}

fn member(
    word: &str,
    aliases: &HashMap<String, Vec<String>>,
    depth: usize,
    out: &mut Vec<(String, String)>,
) {
    if let Some((prefix, inside)) = group(word) {
        let mut nested = Vec::new();
        members(inside, aliases, depth + 1, &mut nested);
        out.extend(nested.into_iter().map(|(_, own)| {
            let own = if prefix.is_empty() {
                own
            } else {
                format!("{prefix}.{own}")
            };
            (own.clone(), own)
        }));
    } else if let Some((before, after, from, to)) = row(word) {
        out.extend((from.min(to)..=from.max(to)).take(MOST).map(|n| {
            let own = format!("{before}{n}{after}");
            (own.clone(), own)
        }));
    } else {
        out.push((word.to_string(), word.to_string()));
    }
}

/// One sheet with its buses, and the net behind each name on it.
pub(crate) struct Sheet {
    pub path: String,
    pub buses: Vec<Bus>,
    pub nets: HashMap<String, usize>,
}

/// Pairs of nets that a bus makes one.
pub(crate) fn joins(
    sheets: &[Sheet],
    aliases: &HashMap<String, Vec<String>>,
) -> Vec<(usize, usize)> {
    let all: Vec<(usize, &Bus)> = sheets
        .iter()
        .enumerate()
        .flat_map(|(i, s)| s.buses.iter().map(move |b| (i, b)))
        .collect();
    if all.is_empty() {
        return Vec::new();
    }
    let mut parent: Vec<usize> = (0..all.len()).collect();
    // A name on a sheet, a global name anywhere, and a pin of a sheet with the label inside.
    let mut on_sheet: HashMap<(usize, &str), usize> = HashMap::new();
    let mut anywhere: HashMap<&str, usize> = HashMap::new();
    let mut inside: HashMap<(&str, String), Vec<usize>> = HashMap::new();
    for (k, (sheet, bus)) in all.iter().enumerate() {
        for (name, kind) in &bus.labels {
            let first = *on_sheet.entry((*sheet, name)).or_insert(k);
            union(&mut parent, first, k);
            match kind {
                LabelKind::Global => {
                    let first = *anywhere.entry(name).or_insert(k);
                    union(&mut parent, first, k);
                }
                LabelKind::Hierarchical => inside
                    .entry((&sheets[*sheet].path, name.to_ascii_lowercase()))
                    .or_default()
                    .push(k),
                LabelKind::Local => {}
            }
        }
    }
    for (k, (_, bus)) in all.iter().enumerate() {
        for (path, name) in &bus.pins {
            for &other in inside
                .get(&(path.as_str(), name.to_ascii_lowercase()))
                .into_iter()
                .flatten()
            {
                union(&mut parent, k, other);
            }
        }
    }
    let mut first: HashMap<(usize, String), usize> = HashMap::new();
    let mut out = Vec::new();
    for (k, (sheet, bus)) in all.iter().enumerate() {
        let of = find(&mut parent, k);
        for (name, _) in &bus.labels {
            for (shared, own) in nets_of(name, aliases) {
                let Some(&net) = sheets[*sheet].nets.get(&own) else {
                    continue;
                };
                let first = *first.entry((of, shared)).or_insert(net);
                if first != net {
                    out.push((first, net));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own(name: &str) -> Vec<String> {
        let aliases = HashMap::from([(
            "DDR".to_string(),
            vec!["DQ[0..2]".to_string(), "~{CS}".to_string()],
        )]);
        nets_of(name, &aliases).into_iter().map(|n| n.1).collect()
    }

    #[test]
    fn a_name_stands_for_its_nets() {
        assert_eq!(own("D[2..0]"), ["D0", "D1", "D2"]);
        assert_eq!(own("~{DM[0..1]}"), ["~{DM0}", "~{DM1}"]);
        assert_eq!(own("{SDA SCL}"), ["SDA", "SCL"]);
        assert_eq!(own("A{DDR}"), ["A.DQ0", "A.DQ1", "A.DQ2", "A.~{CS}"]);
        assert_eq!(own("X{A{DDR} CK}").last().unwrap(), "X.CK");
        assert_eq!(own("X{A{DDR} CK}")[0], "X.A.DQ0");
        for plain in [
            "SDA", "~{CS}", "V_{REF}", "I^{2}C", "A[3]", "D[a..b]", "{A}B",
        ] {
            assert!(!is_bus_name(plain), "{plain}");
        }
        assert!(is_bus_name("PWR{I^{2}C}"));
    }
}
