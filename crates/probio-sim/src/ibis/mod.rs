//! Drivers and receivers from IBIS files: what the pins of a chip draw at each voltage, and how they switch.
//!
//! The file is read here, `buffer` makes a driver of it. See `docs/BOARD_PHYSICS.md`.

mod buffer;

pub use buffer::{Buffer, Corner, Drive, Fixture};

use std::collections::BTreeMap;

/// A column of three: typical, slow and fast. Where the file has none, the typical value stands in.
pub type Three = [f64; 3];

const LARGEST_BYTES: usize = 64 << 20;

/// Volts and amperes, the latter into the chip.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Curve {
    pub volts: Vec<f64>,
    pub amps: Vec<Three>,
}

/// An edge as it was recorded, with what the pin was loaded with.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Recording {
    pub ohm: f64,
    pub volts_at: Three,
    /// Beside the resistor, and in series with the pin: farads and henries. None of it is in most files.
    pub has_parasitics: bool,
    pub seconds: Vec<f64>,
    pub volts: Vec<Three>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Role {
    Input,
    #[default]
    PushPull,
    /// Only pulls down, or only up.
    OpenDrain,
    OpenSource,
    /// Resistors to the supplies.
    Terminator,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Model {
    pub name: String,
    pub role: Role,
    /// It can be read as well as driven.
    pub is_input_too: bool,
    pub farad: Three,
    pub supply: Three,
    /// What each table counts from.
    pub pull_up_at: Three,
    pub pull_down_at: Three,
    pub power_clamp_at: Three,
    pub ground_clamp_at: Three,
    pub pull_up: Curve,
    pub pull_down: Curve,
    pub power_clamp: Curve,
    pub ground_clamp: Curve,
    /// Resistors of a terminator.
    pub to_ground_ohm: Option<Three>,
    pub to_power_ohm: Option<Three>,
    /// Volts and seconds from 20 to 80 %, and the load they were found on.
    pub rises: Option<[Three; 2]>,
    pub falls: Option<[Three; 2]>,
    pub ramp_ohm: f64,
    pub rising: Vec<Recording>,
    pub falling: Vec<Recording>,
    /// Below the first an input reads low, above the second high.
    pub thresholds: Option<[f64; 2]>,
    /// Parts of the model that are not used here.
    pub left_out: Vec<String>,
    /// Why it can't be used at all.
    pub refused: Option<String>,
}

/// Resistance, inductance and capacitance between die and pin.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Lead {
    pub ohm: f64,
    pub henry: f64,
    pub farad: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pin {
    pub number: String,
    pub signal: String,
    /// A model or a selector.
    pub model: String,
    pub lead: Option<Lead>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Component {
    pub name: String,
    pub maker: String,
    pub package: [Lead; 3],
    pub pins: Vec<Pin>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ibis {
    pub components: Vec<Component>,
    /// Models to choose from, with a remark for each. The first is meant unless another is chosen.
    pub selectors: BTreeMap<String, Vec<(String, String)>>,
    pub models: Vec<Model>,
}

/// `4.9mA`, `1.2e-12`, `50`. Only the first letter behind a number counts.
fn number(text: &str) -> Option<f64> {
    let b = text.as_bytes();
    let digits = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let start = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let mut end = digits(start);
    let mut count = end - start;
    if b.get(end) == Some(&b'.') {
        let after = digits(end + 1);
        count += after - end - 1;
        end = after;
    }
    if count == 0 {
        return None;
    }
    if matches!(b.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(b.get(end + 1), Some(b'+' | b'-')));
        let after = digits(end + 1 + sign);
        if after > end + 1 + sign {
            end = after;
        }
    }
    let value: f64 = text[..end].parse().ok()?;
    let scale = match b.get(end) {
        Some(b'T') => 1e12,
        Some(b'G') => 1e9,
        Some(b'M') => 1e6,
        Some(b'k') => 1e3,
        Some(b'm') => 1e-3,
        Some(b'u') => 1e-6,
        Some(b'n') => 1e-9,
        Some(b'p') => 1e-12,
        Some(b'f') => 1e-15,
        _ => 1.0,
    };
    Some(value * scale).filter(|v| v.is_finite())
}

/// Three columns, of which only the first has to be there.
fn three(words: &[&str]) -> Option<Three> {
    let typical = number(words.first()?)?;
    let other = |i: usize| words.get(i).and_then(|w| number(w)).unwrap_or(typical);
    Some([typical, other(1), other(2)])
}

/// `Vinl = 0.8V` and `Vinl 0.8V` alike.
fn setting(line: &str) -> (String, Vec<&str>) {
    let mut words = line
        .split(|c: char| c.is_whitespace() || c == '=')
        .filter(|w| !w.is_empty());
    let name = words.next().unwrap_or_default().to_ascii_lowercase();
    (name, words.collect())
}

/// `[Pullup Reference]` as `pullup reference`. Underscores stand for spaces.
fn keyword(line: &str) -> Option<(String, &str)> {
    let end = line.find(']')?;
    let name = line.strip_prefix('[')?.get(..end - 1)?;
    let name: Vec<&str> = name
        .split(|c: char| c.is_whitespace() || c == '_')
        .filter(|w| !w.is_empty())
        .collect();
    Some((
        name.join(" ").to_ascii_lowercase(),
        line.get(end + 1..)?.trim(),
    ))
}

fn role_of(kind: &str) -> Result<(Role, bool), String> {
    let kind = kind.to_ascii_lowercase();
    let (io, plain) = kind
        .strip_prefix("i/o")
        .map_or((false, kind.as_str()), |r| {
            (true, r.trim_start_matches('_'))
        });
    let role = match plain {
        "input" => Role::Input,
        "" | "output" | "3-state" => Role::PushPull,
        "open_drain" | "open_sink" => Role::OpenDrain,
        "open_source" => Role::OpenSource,
        "terminator" => Role::Terminator,
        _ => return Err(format!("Models of the type {kind} are not supported")),
    };
    Ok((role, io || role == Role::Input))
}

impl Model {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            ramp_ohm: 50.0,
            refused: Some("It has no Model_type".to_string()),
            ..Self::default()
        }
    }

    fn curve(&mut self, section: &str) -> Option<&mut Curve> {
        Some(match section {
            "pullup" => &mut self.pull_up,
            "pulldown" => &mut self.pull_down,
            "power clamp" => &mut self.power_clamp,
            "gnd clamp" => &mut self.ground_clamp,
            _ => return None,
        })
    }

    /// One line below the keyword of a section.
    fn line(&mut self, section: &str, line: &str) -> Result<(), String> {
        let words: Vec<&str> = line.split_whitespace().collect();
        match section {
            "model" => {
                let (name, values) = setting(line);
                let first = values.first().and_then(|v| number(v));
                match name.as_str() {
                    "model_type" => match role_of(values.first().copied().unwrap_or_default()) {
                        Ok((role, input)) => {
                            (self.role, self.is_input_too, self.refused) = (role, input, None);
                        }
                        Err(why) => self.refused = Some(why),
                    },
                    "vinl" => self.thresholds.get_or_insert([0.8, 2.0])[0] = first.unwrap_or(0.8),
                    "vinh" => self.thresholds.get_or_insert([0.8, 2.0])[1] = first.unwrap_or(2.0),
                    // Some files divide it among the supplies.
                    n if n.starts_with("c_comp") => {
                        let more = three(&values).ok_or("C_comp has no value")?;
                        for (sum, v) in self.farad.iter_mut().zip(more) {
                            *sum += v;
                        }
                    }
                    _ => {}
                }
            }
            "pullup" | "pulldown" | "power clamp" | "gnd clamp" => {
                let Some(curve) = self.curve(section) else {
                    return Ok(());
                };
                let volts = words.first().and_then(|w| number(w));
                let amps = words.get(1..).and_then(three);
                let (Some(volts), Some(amps)) = (volts, amps) else {
                    return Err(format!(
                        "A line of its {section} table can't be read: {line}"
                    ));
                };
                curve.volts.push(volts);
                curve.amps.push(amps);
            }
            "ramp" => {
                let (name, values) = setting(line);
                if name == "r_load" {
                    self.ramp_ohm = values.first().and_then(|v| number(v)).unwrap_or(50.0);
                } else if name.starts_with("dv/dt_") {
                    let parts: Vec<Option<(f64, f64)>> = values
                        .iter()
                        .map(|v| {
                            let (volts, seconds) = v.split_once('/')?;
                            Some((number(volts)?, number(seconds)?))
                        })
                        .collect();
                    let typical = parts.first().copied().flatten();
                    let found = typical.map(|t| {
                        let of = |i: usize| parts.get(i).copied().flatten().unwrap_or(t);
                        [[t.0, of(1).0, of(2).0], [t.1, of(1).1, of(2).1]]
                    });
                    if name.ends_with('r') {
                        self.rises = found;
                    } else {
                        self.falls = found;
                    }
                }
            }
            "rising waveform" | "falling waveform" => {
                let all = if section.starts_with('r') {
                    &mut self.rising
                } else {
                    &mut self.falling
                };
                let Some(r) = all.last_mut() else {
                    return Ok(());
                };
                if let Some(seconds) = words.first().and_then(|w| number(w)) {
                    let volts = words.get(1..).and_then(three);
                    r.volts
                        .push(volts.ok_or_else(|| format!("A waveform can't be read: {line}"))?);
                    r.seconds.push(seconds);
                    return Ok(());
                }
                let (name, values) = setting(line);
                let value = values.first().and_then(|v| number(v)).unwrap_or(0.0);
                match name.as_str() {
                    "r_fixture" => r.ohm = value,
                    "v_fixture" => r.volts_at = [value; 3],
                    "v_fixture_min" => r.volts_at[1] = value,
                    "v_fixture_max" => r.volts_at[2] = value,
                    _ => r.has_parasitics |= value.abs() > 0.0,
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The keywords of a model that stand on one line.
    fn keyword(&mut self, name: &str, rest: &str) {
        let words: Vec<&str> = rest.split_whitespace().collect();
        let values = three(&words);
        match name {
            "voltage range" => {
                self.supply = values.unwrap_or(self.supply);
            }
            "pullup reference" => self.pull_up_at = values.unwrap_or(self.pull_up_at),
            "pulldown reference" => self.pull_down_at = values.unwrap_or(self.pull_down_at),
            "power clamp reference" => self.power_clamp_at = values.unwrap_or(self.power_clamp_at),
            "gnd clamp reference" => self.ground_clamp_at = values.unwrap_or(self.ground_clamp_at),
            "rgnd" => self.to_ground_ohm = values,
            "rpower" => self.to_power_ohm = values,
            "rising waveform" => self.rising.push(Recording::default()),
            "falling waveform" => self.falling.push(Recording::default()),
            "driver schedule" => {
                self.refused = Some("It switches in steps, which is not supported".to_string());
            }
            "external model" => self.left_out.push("an external model".to_string()),
            "algorithmic model" => self.left_out.push("an equaliser".to_string()),
            "add submodel" => self
                .left_out
                .push("a submodel, such as a bus holder".to_string()),
            "rac" | "cac" => self.left_out.push("an AC terminator".to_string()),
            _ => {}
        }
    }

    /// Whether the tables are fit for use, once all is read.
    fn finish(&mut self) {
        if self.refused.is_some() {
            return;
        }
        self.left_out.dedup();
        // Some files give the references of the tables and no supply, others the supply alone.
        let is_there = |v: &Three| v.iter().any(|v| v.abs() > 1e-9);
        if !is_there(&self.supply) {
            self.supply = if is_there(&self.pull_up_at) {
                self.pull_up_at
            } else {
                self.power_clamp_at
            };
        }
        for at in [&mut self.pull_up_at, &mut self.power_clamp_at] {
            if !is_there(at) {
                *at = self.supply;
            }
        }
        if self.supply.iter().any(|v| *v <= 0.0) {
            self.refused = Some("It states no supply voltage".to_string());
            return;
        }
        for (name, curve) in [
            ("pullup", &mut self.pull_up),
            ("pulldown", &mut self.pull_down),
            ("power clamp", &mut self.power_clamp),
            ("ground clamp", &mut self.ground_clamp),
        ] {
            // Some files run downwards.
            if curve.volts.len() > 1 && curve.volts[0] > curve.volts[1] {
                curve.volts.reverse();
                curve.amps.reverse();
            }
            if curve.volts.len() == 1 || curve.volts.windows(2).any(|w| w[1] < w[0]) {
                self.refused = Some(format!("Its {name} table is not in order"));
                return;
            }
        }
        for r in self.rising.iter().chain(&self.falling) {
            if r.volts.len() < 2 || r.ohm <= 0.0 || r.seconds.windows(2).any(|w| w[1] < w[0]) {
                self.refused = Some("One of its waveforms is not in order".to_string());
                return;
            }
        }
        let needs = match self.role {
            Role::PushPull => [true, true],
            Role::OpenDrain => [false, true],
            Role::OpenSource => [true, false],
            Role::Input | Role::Terminator => [false, false],
        };
        if needs[0] && self.pull_up.volts.is_empty() || needs[1] && self.pull_down.volts.is_empty()
        {
            self.refused = Some("It drives, but has no table of its current".to_string());
        }
    }

    #[must_use]
    pub fn drives(&self) -> bool {
        self.refused.is_none() && !matches!(self.role, Role::Input | Role::Terminator)
    }
}

impl Ibis {
    /// Read a file. Models that can't be used are kept and say why.
    ///
    /// # Errors
    /// If it is no IBIS file, or a line that matters can't be read.
    pub fn read(text: &str) -> Result<Self, String> {
        if text.len() > LARGEST_BYTES {
            return Err("The file is larger than 64 MB".to_string());
        }
        let mut out = Self::default();
        let mut section = String::new();
        let mut comment = '|';
        let mut selector = String::new();
        let mut is_ibis = false;
        for (at, raw) in text.lines().enumerate() {
            let line = raw.split(comment).next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            let name_line = |why: String| format!("Line {}: {why}", at + 1);
            if let Some((name, rest)) = keyword(line) {
                match name.as_str() {
                    "ibis ver" => is_ibis = true,
                    "comment char" => comment = rest.chars().next().unwrap_or('|'),
                    "end" => break,
                    "component" => out.components.push(Component {
                        name: rest.to_string(),
                        ..Component::default()
                    }),
                    "manufacturer" => {
                        if let Some(c) = out.components.last_mut() {
                            c.maker = rest.to_string();
                        }
                    }
                    "model selector" => {
                        selector = rest.to_string();
                        out.selectors.entry(selector.clone()).or_default();
                    }
                    "model" => out.models.push(Model::new(rest)),
                    _ => {
                        if let Some(m) = out.models.last_mut() {
                            m.keyword(&name, rest);
                        }
                    }
                }
                section = name;
                continue;
            }
            match section.as_str() {
                "package" => {
                    if let Some(c) = out.components.last_mut() {
                        c.package_line(line);
                    }
                }
                "pin" => {
                    if let Some(c) = out.components.last_mut() {
                        c.pins.extend(pin(line));
                    }
                }
                "model selector" => {
                    let (model, about) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
                    let about = about.trim().trim_matches('"').to_string();
                    if let Some(all) = out.selectors.get_mut(&selector) {
                        all.push((model.to_string(), about));
                    }
                }
                // What follows a submodel is its own.
                _ => {
                    if let Some(m) = out.models.last_mut() {
                        m.line(&section, line).map_err(name_line)?;
                    }
                }
            }
            if section == "submodel" {
                break;
            }
        }
        if !is_ibis {
            return Err("This is not an IBIS file: it has no [IBIS Ver]".to_string());
        }
        for m in &mut out.models {
            m.finish();
        }
        Ok(out)
    }

    #[must_use]
    pub fn model(&self, name: &str) -> Option<&Model> {
        self.models.iter().find(|m| m.name == name)
    }

    /// The models a pin can have. More than one if the file leaves the choice.
    #[must_use]
    pub fn models_of(&self, pin: &Pin) -> Vec<&Model> {
        self.selectors.get(&pin.model).map_or_else(
            || self.model(&pin.model).into_iter().collect(),
            |all| all.iter().filter_map(|(m, _)| self.model(m)).collect(),
        )
    }
}

impl Component {
    fn package_line(&mut self, line: &str) {
        let (name, values) = setting(line);
        let Some(v) = three(&values) else { return };
        for (lead, v) in self.package.iter_mut().zip(v) {
            match name.as_str() {
                "r_pkg" => lead.ohm = v,
                "l_pkg" => lead.henry = v,
                "c_pkg" => lead.farad = v,
                _ => {}
            }
        }
    }

    /// What is between die and board at a pin. The value of the pin goes before that of the package.
    #[must_use]
    pub fn lead(&self, pin: &Pin, corner: Corner) -> Lead {
        pin.lead.unwrap_or(self.package[corner as usize])
    }
}

fn pin(line: &str) -> Option<Pin> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let [number_, signal, model, rest @ ..] = &words[..] else {
        return None;
    };
    // The heading of the columns.
    if signal.eq_ignore_ascii_case("signal_name") {
        return None;
    }
    // Their order is always the same.
    let lead = match rest {
        [r, l, c, ..] => match (number(r), number(l), number(c)) {
            (Some(ohm), Some(henry), Some(farad)) => Some(Lead { ohm, henry, farad }),
            _ => None,
        },
        _ => None,
    };
    Some(Pin {
        number: (*number_).to_string(),
        signal: (*signal).to_string(),
        model: (*model).to_string(),
        lead,
    })
}

#[cfg(test)]
mod tests {
    use super::number;

    #[test]
    fn numbers_have_one_letter_of_scale() {
        let near = |t: &str, v: f64| (number(t).unwrap() - v).abs() <= 1e-12 * v.abs();
        assert!(near("4.9mA", 4.9e-3) && near("1.2345e-12", 1.2345e-12) && near("-.5V", -0.5));
        assert!(near("50Mohm", 5e7) && near("0.2000ns", 2e-10) && near("3E", 3.0));
        assert!(number("NA").is_none() && number("-").is_none() && number("").is_none());
    }
}
