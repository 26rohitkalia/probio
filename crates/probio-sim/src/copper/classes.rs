//! Impedances that the net classes of a project ask for.
//!
//! KiCad has no field for it, so designers write it into the name of the class: `Z100_inner`,
//! `85Ohm-diff_PCIE`, `SE50`.

use std::collections::HashMap;
use std::path::Path;

use serde_json::Value;

/// Up to here a class is taken to mean one track, above it a pair.
const MOST_OF_ONE_OHM: f64 = 75.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    pub ohm: f64,
    /// Name of the net class.
    pub class: String,
}

/// Of the nets of a board, by index, those in a class whose name states an impedance.
#[must_use]
pub fn asked_beside(board: &Path, nets: &[String]) -> HashMap<usize, Asked> {
    std::fs::read_to_string(board.with_extension("kicad_pro"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .map(|project| asked(&project["net_settings"], nets))
        .unwrap_or_default()
}

fn asked(settings: &Value, nets: &[String]) -> HashMap<usize, Asked> {
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let text = |v: &Value| v.as_str().map(str::to_string);
    // (pattern, class)
    let mut members: Vec<(String, String)> = Vec::new();
    for class in list(&settings["classes"]) {
        // KiCad 6 lists the nets in the class.
        for net in list(&class["nets"]) {
            members.extend(text(&net).zip(text(&class["name"])));
        }
    }
    for (net, classes) in settings["netclass_assignments"]
        .as_object()
        .into_iter()
        .flatten()
    {
        let several = list(classes);
        for class in several.iter().chain(std::iter::once(classes)) {
            members.extend(text(class).map(|c| (net.clone(), c)));
        }
    }
    for p in list(&settings["netclass_patterns"]) {
        members.extend(text(&p["pattern"]).zip(text(&p["netclass"])));
    }
    let members: Vec<(String, Asked)> = members
        .into_iter()
        .filter_map(|(net, class)| {
            let ohm = stated_ohm(&class)?;
            Some((net, Asked { ohm, class }))
        })
        .collect();
    let mut out = HashMap::new();
    for (i, net) in nets.iter().enumerate() {
        if let Some((_, a)) = members.iter().find(|(pattern, _)| fits(pattern, net)) {
            out.insert(i, a.clone());
        }
    }
    out
}

impl Asked {
    /// The figure, if it is one for a pair or for a single track, whichever is asked about.
    #[must_use]
    pub fn of(&self, is_pair: bool) -> Option<f64> {
        (is_pair == (self.ohm > MOST_OF_ONE_OHM)).then_some(self.ohm)
    }
}

/// `100` from `Z100_in`, `100Ohm-diff_HDMI`, `DIFF_100R`. A bare number can be anything.
fn stated_ohm(class: &str) -> Option<f64> {
    let upper = class.to_uppercase().replace('Ω', "OHM");
    upper
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find_map(|word| {
            let tail = ["OHMS", "OHM", "R"]
                .iter()
                .find_map(|t| word.strip_suffix(t));
            let head = ["ZDIFF", "DIFF", "SE", "Z"]
                .iter()
                .find_map(|h| tail.unwrap_or(word).strip_prefix(h));
            head.or(tail)?.parse::<u16>().ok()
        })
        .map(f64::from)
        .filter(|ohm| (25.0..=150.0).contains(ohm))
}

/// `*` stands for any text and `?` for one character.
fn fits(pattern: &str, net: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), net.chars().collect());
    let (mut i, mut k) = (0, 0);
    // Where to go on if what follows the last `*` turns out not to fit.
    let mut back: Option<(usize, usize)> = None;
    while k < n.len() {
        if p.get(i) == Some(&'*') {
            back = Some((i, k));
            i += 1;
        } else if p.get(i).is_some_and(|c| *c == '?' || *c == n[k]) {
            i += 1;
            k += 1;
        } else if let Some((star, from)) = back {
            back = Some((star, from + 1));
            i = star + 1;
            k = from + 1;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_class_can_state_an_impedance() {
        for (name, ohm) in [
            ("Z100_inner", Some(100.0)),
            ("85Ohm-diff_USB_2.0", Some(85.0)),
            ("SE50_outer", Some(50.0)),
            ("DIFF90", Some(90.0)),
            ("USB 90Ω", Some(90.0)),
            ("50R", Some(50.0)),
            ("Default", None),
            ("PWR_100", None),
            ("USB_2.0", None),
            ("Z1", None),
            ("supply", None),
        ] {
            assert_eq!(stated_ohm(name), ohm, "{name}");
        }
    }

    #[test]
    fn classes_find_their_nets() {
        let settings = serde_json::json!({
            "classes": [{ "name": "Default" }, { "name": "SE50", "nets": ["/CLK"] }],
            "netclass_patterns": [
                { "netclass": "Z90", "pattern": "/USB/*_D?" },
                { "netclass": "power", "pattern": "*" }
            ],
            "netclass_assignments": { "/TX_P": ["power", "100Ohm"], "/RX_P": "Z85" }
        });
        let nets = ["/CLK", "/USB/A_DP", "/USB/A_D", "/TX_P", "/RX_P", "GND"].map(String::from);
        let found = asked(&settings, &nets);
        let ohm = |i: usize| found.get(&i).map(|a| a.ohm);
        assert_eq!(
            [ohm(0), ohm(1), ohm(2), ohm(3), ohm(4), ohm(5)],
            [Some(50.0), Some(90.0), None, Some(100.0), Some(85.0), None]
        );
        assert_eq!(found[&0].of(true), None);
        assert_eq!(found[&0].of(false), Some(50.0));
        assert!(asked(&Value::Null, &nets).is_empty());
    }

    #[test]
    fn patterns_go_back_when_they_have_to() {
        assert!(fits("*_P", "/A_P_P"));
        assert!(fits("*", ""));
        assert!(!fits("*_P", "/A_P_N"));
        assert!(!fits("", "x"));
    }
}
