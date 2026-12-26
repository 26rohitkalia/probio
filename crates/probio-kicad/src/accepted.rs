//! Findings that someone looked at and accepted, kept in `probio.toml` beside the project.
//!
//! An accepted finding returns when its verdict gets worse or its figures move by more than a tenth.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::pcb_and_config::{open_for_edit, ConfigError, ProbioConfig};

/// Share by which a figure may move before the finding counts as another one.
const SAME_WITHIN: f64 = 0.1;

/// What a check or tool says. `verdict` is `bad`, `risky` or `open`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// The check or tool it comes from.
    pub source: String,
    pub headline: String,
    #[serde(default)]
    pub because: String,
    pub verdict: String,
}

/// A finding as it was when it was accepted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accepted {
    #[serde(flatten)]
    pub finding: Finding,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing<'a> {
    New,
    Accepted(&'a Accepted),
    /// It was accepted, and is another matter now.
    Changed(&'a Accepted),
}

fn number(word: &str) -> Option<f64> {
    word.trim_matches(|c: char| !c.is_ascii_digit() && c != '-')
        .parse()
        .ok()
        .filter(|_| !word.contains(|c: char| c.is_alphabetic()))
}

/// The same words, whatever the numbers among them.
fn same_words(a: &str, b: &str) -> bool {
    let words = |s: &str| -> Vec<Option<String>> {
        s.split_whitespace()
            .map(|w| number(w).is_none().then(|| w.to_string()))
            .collect()
    };
    words(a) == words(b)
}

fn same_figures(a: &str, b: &str) -> bool {
    let figures = |s: &str| -> Vec<f64> { s.split_whitespace().filter_map(number).collect() };
    let (a, b) = (figures(a), figures(b));
    a.iter()
        .zip(&b)
        .all(|(x, y)| (x - y).abs() <= SAME_WITHIN * x.abs().max(y.abs()))
}

fn severity(verdict: &str) -> u8 {
    match verdict {
        "bad" => 2,
        "risky" => 1,
        _ => 0,
    }
}

impl Finding {
    /// About the same thing, whatever its figures.
    #[must_use]
    pub fn is_about(&self, other: &Self) -> bool {
        self.source == other.source && same_words(&self.headline, &other.headline)
    }
}

impl Accepted {
    fn holds(&self, now: &Finding) -> bool {
        let was = &self.finding;
        // The explanation is worded another way when the finding is not the worst of its tool.
        let is_reworded = !same_words(&was.because, &now.because);
        severity(&now.verdict) <= severity(&was.verdict)
            && same_figures(&was.headline, &now.headline)
            && (is_reworded || same_figures(&was.because, &now.because))
    }
}

/// Whether a finding was accepted, and still is what was accepted.
#[must_use]
pub fn standing<'a>(all: &'a [Accepted], now: &Finding) -> Standing<'a> {
    match all.iter().find(|a| a.finding.is_about(now)) {
        None => Standing::New,
        Some(a) if a.holds(now) => Standing::Accepted(a),
        Some(a) => Standing::Changed(a),
    }
}

/// Accept a finding, in place of what was accepted about the same thing. An empty reason withdraws it.
pub fn accept(all: &mut Vec<Accepted>, finding: Finding, reason: &str) {
    all.retain(|a| !a.finding.is_about(&finding));
    let reason = reason.trim().to_string();
    if !reason.is_empty() {
        all.push(Accepted { finding, reason });
    }
}

impl ProbioConfig {
    /// Replace only the `[[accepted]]` in a config file.
    ///
    /// # Errors
    /// If the file can't be read or written.
    pub fn save_accepted(path: &Path, all: &[Accepted]) -> Result<(), ConfigError> {
        let mut file = open_for_edit(path)?;
        let mut tables = toml_edit::ArrayOfTables::new();
        for a in all {
            let mut t = toml_edit::Table::new();
            for (key, text) in [
                ("source", &a.finding.source),
                ("headline", &a.finding.headline),
                ("because", &a.finding.because),
                ("verdict", &a.finding.verdict),
                ("reason", &a.reason),
            ] {
                t[key] = toml_edit::value(text);
            }
            tables.push(t);
        }
        if tables.is_empty() {
            file.remove("accepted");
        } else {
            file["accepted"] = toml_edit::Item::ArrayOfTables(tables);
        }
        fs::write(path, file.to_string())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(headline: &str, because: &str, verdict: &str) -> Finding {
        Finding {
            source: "Crosstalk".into(),
            headline: headline.into(),
            because: because.into(),
            verdict: verdict.into(),
        }
    }

    #[test]
    fn an_accepted_finding_returns_when_it_changes() {
        let was = finding(
            "CLK disturbs U30",
            "It moves by 403 mV, over 37 mm.",
            "risky",
        );
        let mut all = Vec::new();
        accept(&mut all, was.clone(), " Slow signal. ");
        assert_eq!(all[0].reason, "Slow signal.");
        let is = |headline: &str, because: &str, verdict: &str| match standing(
            &all,
            &finding(headline, because, verdict),
        ) {
            Standing::New => "new",
            Standing::Accepted(_) => "accepted",
            Standing::Changed(_) => "changed",
        };
        let head = "CLK disturbs U30";
        assert_eq!(
            is(head, "It moves by 420 mV, over 37 mm.", "risky"),
            "accepted"
        );
        assert_eq!(
            is(head, "It moves by 520 mV, over 37 mm.", "risky"),
            "changed"
        );
        assert_eq!(is(head, "Another wording, 900 mV.", "risky"), "accepted");
        assert_eq!(is(head, &was.because, "bad"), "changed");
        // The number in a name belongs to the name.
        assert_eq!(is("CLK disturbs U31", &was.because, "risky"), "new");
        assert_eq!(standing(&[], &was), Standing::New);
        accept(&mut all, was, "");
        assert!(all.is_empty());
    }

    #[test]
    fn they_are_kept_beside_the_rest_of_the_file() {
        let path =
            std::env::temp_dir().join(format!("probio_accepted_{}.toml", std::process::id()));
        std::fs::write(&path, "schema_version = 1\n# mine\nprobes = [\"out\"]\n").unwrap();
        let mut all = Vec::new();
        accept(
            &mut all,
            finding("R1 at 90 °C", "", "risky"),
            "Rated for 155 °C",
        );
        ProbioConfig::save_accepted(&path, &all).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("# mine") && text.contains("[[accepted]]"),
            "{text}"
        );
        assert_eq!(ProbioConfig::load(&path).unwrap().accepted, all);
        ProbioConfig::save_accepted(&path, &[]).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("accepted"));
        std::fs::remove_file(&path).unwrap();
    }
}
