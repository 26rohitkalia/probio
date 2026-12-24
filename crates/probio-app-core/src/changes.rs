//! What a change to a design did: to the circuit itself, and to how it behaves.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use probio_core::signal::PlotData;
use probio_core::value::format_engineering;
use probio_core::Unit;
use probio_kicad::{SchematicComponent, SchematicDocument};
use probio_sim::{BoardReport, CircuitLintFinding, SpecResult};
use serde::Serialize;

use crate::share::is_internal_trace_name;

/// One version of the design. Without a run, only the circuits are compared.
#[derive(Debug, Clone, Copy)]
pub struct Version<'a> {
    pub doc: &'a SchematicDocument,
    pub run: Option<Run<'a>>,
}

#[derive(Debug, Clone, Copy)]
pub struct Run<'a> {
    pub plot: &'a PlotData,
    pub checks: &'a BoardReport,
    /// Both versions are held to the same limits, those of the newer one.
    pub limits: &'a [SpecResult],
}

/// Something that had one value and now has another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Changed {
    pub what: String,
    pub before: String,
    pub after: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Changes {
    /// The older version could be simulated and the newer one can't.
    pub broke: bool,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// Values, footprints and whether a part is fitted.
    pub parts: Vec<Changed>,
    /// Pins that moved from one net to another.
    pub wiring: Vec<Changed>,
    pub new_findings: Vec<CircuitLintFinding>,
    pub gone_findings: Vec<CircuitLintFinding>,
    /// Limits that moved or that a version doesn't meet, with whether the older and newer one do.
    pub limits: Vec<(Changed, bool, bool)>,
    /// Voltages that moved, the biggest first.
    pub voltages: Vec<Changed>,
    /// What each supply gives.
    pub currents: Vec<Changed>,
}

impl Changes {
    #[must_use]
    pub fn between(before: Version<'_>, after: Version<'_>) -> Self {
        let mut out = Self::default();
        out.compare_parts(before.doc, after.doc);
        out.wiring = moved_pins(before.doc, after.doc);
        if let (Some(a), Some(b)) = (before.run, after.run) {
            out.new_findings = only_in(&b.checks.findings, &a.checks.findings);
            out.gone_findings = only_in(&a.checks.findings, &b.checks.findings);
            for (old, new) in a.limits.iter().zip(b.limits) {
                let changed = Changed {
                    what: new.name.clone(),
                    before: old.measured_text(),
                    after: new.measured_text(),
                };
                if !new.pass || !old.pass || changed.before != changed.after {
                    out.limits.push((changed, old.pass, new.pass));
                }
            }
            out.voltages = moved_voltages(after.doc, a, b);
            out.currents = moved_currents(a.checks, b.checks);
        }
        out
    }

    /// The change broke something: a new problem, or a limit that is no longer met.
    #[must_use]
    pub fn is_worse(&self) -> bool {
        self.broke
            || self.new_findings.iter().any(|f| f.severity == "ERROR")
            || self.limits.iter().any(|(_, was, is)| *was && !*is)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.changes_circuit() && !self.changes_behaviour()
    }

    fn changes_circuit(&self) -> bool {
        !(self.added.is_empty()
            && self.removed.is_empty()
            && self.parts.is_empty()
            && self.wiring.is_empty())
    }

    fn changes_behaviour(&self) -> bool {
        !(self.new_findings.is_empty()
            && self.gone_findings.is_empty()
            && self.limits.is_empty()
            && self.voltages.is_empty()
            && self.currents.is_empty())
    }

    fn compare_parts(&mut self, before: &SchematicDocument, after: &SchematicDocument) {
        let (old, new) = (parts(before), parts(after));
        // A part that got another number is still the same symbol.
        let key = |c: &SchematicComponent| (c.sheet_path.clone(), c.uuid.clone());
        let by_symbol: HashMap<_, _> = old.values().map(|c| (key(c), *c)).collect();
        let mut matched = HashSet::new();
        for (name, now) in &new {
            let same = by_symbol.get(&key(now)).copied();
            let Some(was) = same.or_else(|| old.get(name).copied()) else {
                self.added.push(titled(now));
                continue;
            };
            matched.insert(name_of(was));
            let mut say = |what: &str, a: &str, b: &str| {
                if a != b {
                    let or_none = |s: &str| if s.is_empty() { "none" } else { s }.to_string();
                    self.parts.push(Changed {
                        what: format!("{name}{what}"),
                        before: or_none(a),
                        after: or_none(b),
                    });
                }
            };
            say(" name", name_of(was), name);
            say("", &was.value, &now.value);
            say(" footprint", footprint(was), footprint(now));
            say(" fitted", fitted(was), fitted(now));
        }
        self.removed = old
            .iter()
            .filter(|(name, _)| !matched.contains(*name))
            .map(|(_, c)| titled(c))
            .collect();
    }

    /// The whole report. `note` is what else the reader has to know.
    #[must_use]
    pub fn to_markdown(&self, title: &str, note: Option<&str>) -> String {
        let mut md = format!("# {title}\n\n");
        let broken = self
            .limits
            .iter()
            .filter(|(_, was, is)| *was && !*is)
            .count();
        let problems = self
            .new_findings
            .iter()
            .filter(|f| f.severity == "ERROR")
            .count();
        let headline = match (problems, broken) {
            _ if self.broke => "It can no longer be simulated.".to_string(),
            (0, 0) if self.is_empty() => "Nothing changed.".to_string(),
            (0, 0) if note.is_some() => "The circuit changed.".to_string(),
            (0, 0) => "Nothing got worse.".to_string(),
            _ => {
                [
                    (problems > 0).then(|| count(problems, "new problem")),
                    (broken > 0).then(|| format!("{} no longer met", count(broken, "limit"))),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(", ")
                    + "."
            }
        };
        let _ = writeln!(md, "**{headline}**");
        if let Some(note) = note {
            let _ = writeln!(md, "\n{}", cell(note));
        }
        if !self.limits.is_empty() {
            md.push_str("\n## Limits\n\n| Limit | Before | After | |\n|---|---|---|---|\n");
            for (c, was, is) in &self.limits {
                let verdict = match (was, is) {
                    (true, false) => "**no longer met**",
                    (false, true) => "now met",
                    (true, true) => "met",
                    (false, false) => "still not met",
                };
                let _ = writeln!(
                    md,
                    "| {} | {} | {} | {verdict} |",
                    cell(&c.what),
                    cell(&c.before),
                    cell(&c.after)
                );
            }
        }
        for (title, findings) in [
            ("New findings", &self.new_findings),
            ("No longer found", &self.gone_findings),
        ] {
            if findings.is_empty() {
                continue;
            }
            let _ = writeln!(md, "\n## {title}\n");
            for f in findings {
                let kind = match f.severity.as_str() {
                    "ERROR" => "Problem",
                    "WARNING" => "Risk",
                    _ => "Note",
                };
                let fix = if title.starts_with("New") && !f.fix.is_empty() {
                    format!(" {}", cell(&f.fix))
                } else {
                    String::new()
                };
                let _ = writeln!(
                    md,
                    "- **{kind}** {}: {}.{fix}",
                    cell(&f.reference),
                    cell(f.headline.trim_end_matches('.'))
                );
            }
        }
        if self.changes_circuit() {
            md.push_str("\n## Circuit\n\n");
            for (what, all) in [("Added", &self.added), ("Removed", &self.removed)] {
                if !all.is_empty() {
                    let _ = writeln!(md, "- {what}: {}", cell(&all.join(", ")));
                }
            }
            for c in self.parts.iter().chain(&self.wiring) {
                let _ = writeln!(
                    md,
                    "- {}: {} → {}",
                    cell(&c.what),
                    cell(&c.before),
                    cell(&c.after)
                );
            }
        }
        for (title, all) in [
            ("Voltages", &self.voltages),
            ("Current from each supply", &self.currents),
        ] {
            if all.is_empty() {
                continue;
            }
            let _ = writeln!(
                md,
                "\n## {title}\n\n| Net | Before | After |\n|---|---|---|"
            );
            for c in all.iter().take(MOST) {
                let _ = writeln!(
                    md,
                    "| {} | {} | {} |",
                    cell(&c.what),
                    cell(&c.before),
                    cell(&c.after)
                );
            }
            if all.len() > MOST {
                let _ = writeln!(md, "\n{} more moved less.", all.len() - MOST);
            }
        }
        md
    }
}

/// Lines a table of readings can have.
const MOST: usize = 12;

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// Text from the design, kept from turning into Markdown or HTML.
fn cell(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' | '\r' => out.push(' '),
            '<' => out.push_str("&lt;"),
            '|' | '*' | '`' | '[' | ']' | '\\' | '~' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

fn name_of(c: &SchematicComponent) -> &str {
    if c.part.is_empty() {
        &c.reference
    } else {
        &c.part
    }
}

/// Real parts by name, one entry for a chip of several units.
fn parts(doc: &SchematicDocument) -> BTreeMap<&str, &SchematicComponent> {
    let mut out = BTreeMap::new();
    for c in &doc.components {
        if !c.is_power_symbol() && !c.is_pwr_flag() && !c.reference.starts_with('#') {
            out.entry(name_of(c)).or_insert(c);
        }
    }
    out
}

fn titled(c: &SchematicComponent) -> String {
    format!("{} ({})", name_of(c), c.value)
}

fn footprint(c: &SchematicComponent) -> &str {
    c.properties.get("Footprint").map_or("", String::as_str)
}

const fn fitted(c: &SchematicComponent) -> &'static str {
    if c.dnp {
        "no"
    } else {
        "yes"
    }
}

/// Pins that left the net they were on. Nets are matched by the pins they share, so that a new name
/// alone is told as such, and joining two nets moves only the smaller one.
fn moved_pins(before: &SchematicDocument, after: &SchematicDocument) -> Vec<Changed> {
    type Pins = HashMap<(String, String), Option<usize>>;
    let pins = |doc: &SchematicDocument| -> Pins {
        let nets: HashMap<_, _> = doc
            .nets
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id, i))
            .collect();
        let owners: HashMap<_, _> = doc.components.iter().map(|c| (c.id, c)).collect();
        doc.pins
            .iter()
            .filter_map(|p| {
                let c = owners.get(&p.component)?;
                let real =
                    !c.is_power_symbol() && !c.is_pwr_flag() && !c.reference.starts_with('#');
                let net = p.net.and_then(|n| nets.get(&n).copied());
                real.then(|| ((name_of(c).to_string(), p.number.clone()), net))
            })
            .collect()
    };
    let (old, new) = (pins(before), pins(after));
    let mut shared: HashMap<(usize, usize), usize> = HashMap::new();
    for (pin, now) in &new {
        if let (Some(Some(was)), Some(now)) = (old.get(pin), now) {
            *shared.entry((*was, *now)).or_default() += 1;
        }
    }
    let mut pairs: Vec<_> = shared.into_iter().collect();
    let same_name = |(a, b): (usize, usize)| before.nets[a].name == after.nets[b].name;
    pairs.sort_by_key(|&(p, n)| (std::cmp::Reverse((n, same_name(p))), p));
    let (mut to_old, mut taken) = (HashMap::new(), HashSet::new());
    for ((a, b), _) in pairs {
        if !to_old.contains_key(&b) && taken.insert(a) {
            to_old.insert(b, a);
        }
    }
    let name = |doc: &SchematicDocument, net: Option<usize>| {
        net.map_or_else(
            || "nothing".to_string(),
            |n| {
                if doc.nets[n].is_unnamed() {
                    beside(doc, n)
                } else {
                    doc.nets[n].name.clone()
                }
            },
        )
    };
    let mut moves: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for (pin, now) in &new {
        let Some(was) = old.get(pin) else { continue };
        if now.is_some_and(|n| to_old.get(&n) == was.as_ref()) || now.is_none() && was.is_none() {
            continue;
        }
        let ends = (name(before, *was), name(after, *now));
        moves
            .entry(ends)
            .or_default()
            .push(format!("{} pin {}", pin.0, pin.1));
    }
    let mut out: Vec<Changed> = to_old
        .iter()
        .filter(|(b, a)| {
            let (a, b) = (&before.nets[**a], &after.nets[**b]);
            a.name != b.name && !a.is_unnamed() && !b.is_unnamed()
        })
        .map(|(b, a)| Changed {
            what: "Net name".to_string(),
            before: before.nets[*a].name.clone(),
            after: after.nets[*b].name.clone(),
        })
        .collect();
    out.sort_by(|a, b| a.before.cmp(&b.before));
    out.extend(moves.into_iter().map(|((from, to), mut pins)| {
        pins.sort();
        let more = pins.len().saturating_sub(4);
        pins.truncate(4);
        let rest = if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        Changed {
            what: format!("{}{rest}", pins.join(", ")),
            before: from,
            after: to,
        }
    }));
    out
}

/// A net without a name is best known by a pin on it.
fn beside(doc: &SchematicDocument, net: usize) -> String {
    let on: HashSet<_> = doc.nets[net].pins.iter().collect();
    let mut pins: Vec<String> = doc
        .pins
        .iter()
        .filter(|p| on.contains(&p.id))
        .filter_map(|p| {
            let c = doc.components.iter().find(|c| c.id == p.component)?;
            (!c.reference.starts_with('#')).then(|| format!("{} pin {}", name_of(c), p.number))
        })
        .collect();
    pins.sort();
    pins.first()
        .map_or_else(|| doc.nets[net].name.clone(), |p| format!("the net of {p}"))
}

/// Findings of one version the other doesn't have. The numbers in them may differ, but one that got
/// more serious counts as new.
fn only_in(these: &[CircuitLintFinding], those: &[CircuitLintFinding]) -> Vec<CircuitLintFinding> {
    let key = |f: &CircuitLintFinding| {
        // One finding for all parts with the same conflict: which of them comes first says nothing.
        let about = if f.rule == "rating-conflict" {
            &f.headline
        } else {
            &f.reference
        };
        (f.rule.clone(), about.clone(), f.severity.clone())
    };
    let mut known: HashMap<_, usize> = HashMap::new();
    for f in those {
        *known.entry(key(f)).or_default() += 1;
    }
    these
        .iter()
        .filter(|f| match known.get_mut(&key(f)) {
            Some(n) if *n > 0 => {
                *n -= 1;
                false
            }
            _ => true,
        })
        .cloned()
        .collect()
}

/// Lowest and highest of a signal.
fn range(plot: &PlotData, name: &str) -> Option<(f64, f64)> {
    let ys = plot
        .traces
        .iter()
        .find(|t| t.name.eq_ignore_ascii_case(name))?
        .values
        .as_real();
    let low = ys.iter().copied().fold(f64::INFINITY, f64::min);
    let high = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    (low.is_finite() && high.is_finite()).then_some((low, high))
}

fn moved_voltages(doc: &SchematicDocument, a: Run<'_>, b: Run<'_>) -> Vec<Changed> {
    if a.plot.is_complex != b.plot.is_complex || a.plot.is_complex {
        return Vec::new();
    }
    // A net that nothing drives floats wherever the solver leaves it, which means nothing.
    let highest = [a, b]
        .iter()
        .flat_map(|r| &r.checks.power)
        .filter(|s| s.from != probio_sim::SupplyFrom::Unknown)
        .map(|s| s.volts.abs())
        .fold(0.0, f64::max);
    let believable =
        |(lo, hi): (f64, f64)| highest <= 0.0 || lo.abs().max(hi.abs()) <= 10.0 * highest;
    let mut moved: Vec<(f64, Changed)> = doc
        .nets
        .iter()
        .filter(|n| !n.is_ground && !n.is_unnamed() && !is_internal_trace_name(&n.name))
        .filter_map(|n| {
            let (was, is) = (range(a.plot, &n.name)?, range(b.plot, &n.name)?);
            let by = (was.0 - is.0).abs().max((was.1 - is.1).abs());
            let size = was.0.abs().max(was.1.abs()).max(0.1);
            (believable(was) && believable(is) && by > 0.02 * size + 0.005).then(|| {
                let show = |(lo, hi): (f64, f64)| {
                    let (lo, hi) = (
                        format_engineering(lo, Unit::Volt),
                        format_engineering(hi, Unit::Volt),
                    );
                    if lo == hi {
                        hi
                    } else {
                        format!("{lo} to {hi}")
                    }
                };
                (
                    by,
                    Changed {
                        what: n.name.clone(),
                        before: show(was),
                        after: show(is),
                    },
                )
            })
        })
        .collect();
    moved.sort_by(|x, y| y.0.total_cmp(&x.0));
    moved.into_iter().map(|(_, c)| c).collect()
}

fn moved_currents(a: &BoardReport, b: &BoardReport) -> Vec<Changed> {
    let mut moved: Vec<(f64, Changed)> = b
        .power
        .iter()
        .filter(|s| s.named)
        .filter_map(|now| {
            let was = a.power.iter().find(|s| s.net == now.net)?;
            let by = (was.amps - now.amps).abs();
            (by > 0.02 * was.amps.abs() + 50e-6).then(|| {
                let show = |amps| format_engineering(amps, Unit::Ampere);
                (
                    by,
                    Changed {
                        what: now.net.clone(),
                        before: show(was.amps),
                        after: show(now.amps),
                    },
                )
            })
        })
        .collect();
    moved.sort_by(|x, y| y.0.total_cmp(&x.0));
    moved.into_iter().map(|(_, c)| c).collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use probio_kicad::parse_kicad_sch_str;

    use super::*;

    const DIVIDER: &str = include_str!("../tests/fixtures/divider.kicad_sch");

    fn doc(edit: impl Fn(&str) -> String) -> SchematicDocument {
        parse_kicad_sch_str(&edit(DIVIDER), Path::new("divider.kicad_sch")).unwrap()
    }

    fn between(a: &SchematicDocument, b: &SchematicDocument) -> Changes {
        Changes::between(Version { doc: a, run: None }, Version { doc: b, run: None })
    }

    #[test]
    fn values_names_and_parts_are_told_apart() {
        let before = doc(str::to_string);
        assert!(between(&before, &before).is_empty());
        let after = doc(|s| s.replace("\"10k\"", "\"22k\"").replace("\"R2\"", "\"R9\""));
        let found = between(&before, &after);
        assert_eq!(found.parts.len(), 2, "{:?}", found.parts);
        assert!(found.added.is_empty() && found.removed.is_empty());
        let md = found.to_markdown("What changed", None);
        assert!(
            md.contains("R1: 10k → 22k") && md.contains("R9 name: R2 → R9"),
            "{md}"
        );
    }

    #[test]
    fn a_label_renamed_moves_no_pins_and_a_cut_wire_does() {
        let before = doc(str::to_string);
        let renamed = between(&before, &doc(|s| s.replace("\"OUT\"", "\"SENSE\"")));
        assert_eq!(renamed.wiring.len(), 1, "{:?}", renamed.wiring);
        assert_eq!(renamed.wiring[0].what, "Net name");
        // The wire from R1 down to R2 goes nowhere now.
        let cut = between(
            &before,
            &doc(|s| s.replace("(xy 100 66.19) (xy 100 60)", "(xy 100 66.19) (xy 130 63)")),
        );
        assert_eq!(cut.wiring.len(), 1, "{:?}", cut.wiring);
        assert!(cut.wiring[0].what.contains(" pin "), "{:?}", cut.wiring);
        assert!(!cut.is_worse());
    }

    #[test]
    fn text_from_the_design_stays_text() {
        assert_eq!(cell("a|b <img> *c*\nd"), "a\\|b &lt;img> \\*c\\* d");
    }
}
