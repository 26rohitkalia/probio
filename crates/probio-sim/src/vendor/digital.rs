//! Digital elements: the `U` devices of the vendor dialect and the gates that the freeware dialect writes as `A`.
//!
//! Inside a part, digital signals are events of XSPICE. Where one meets a pin or an analog element,
//! a bridge stands between them that belongs to the supply of that part. So a 3.3 V part puts out
//! 3.3 V and a 5 V part 5 V in the same circuit. ngspice has a translation of its own for `U`, but it
//! gives every part of a circuit one common voltage.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use super::dialect::{assigned, tokens, unquoted, Part};
use super::expr;

type Outcome<T> = Result<T, String>;

/// A delay that is none, as events need one.
const NONE: f64 = 1e-12;
/// Inputs of a truth table: twice the text with each.
const WIDEST: usize = 9;
/// The vendor dialect takes this share of the longest delay as the typical one, if only that is known.
const TYPICAL_OF_LONGEST: f64 = 1.0 / 1.6;
const TYPICAL_OF_SHORTEST: f64 = 1.0 / 0.4;

/// How the pins of a logic family behave. Data sheets of the families.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Family {
    /// Where an input switches: a share of the supply, or volts.
    ratio: f64,
    volts: f64,
    /// Volts between the supply and a high output.
    below: f64,
    low: f64,
    high_ohms: f64,
    low_ohms: f64,
    /// Pulls an open input high.
    pull: Option<f64>,
    edge: f64,
    open: bool,
    /// Half the distance between the two levels of a Schmitt input, as a share of the supply.
    schmitt: f64,
}

const CMOS: Family = Family {
    ratio: 0.5,
    volts: 0.0,
    below: 0.0,
    low: 0.0,
    high_ohms: 45.0,
    low_ohms: 40.0,
    pull: None,
    edge: 5e-9,
    open: false,
    schmitt: 0.0,
};

const TTL: Family = Family {
    ratio: 0.0,
    volts: 1.35,
    below: 1.4,
    low: 0.2,
    high_ohms: 110.0,
    low_ohms: 20.0,
    pull: Some(20e3),
    edge: 5e-9,
    open: false,
    schmitt: 0.0,
};

fn family(io: &str) -> Outcome<Family> {
    let name = io.to_ascii_uppercase();
    let name = name.strip_prefix("IO_").unwrap_or(&name);
    if name.starts_with("10K") || name.starts_with("100K") || name.starts_with("ECL") {
        return Err("emitter coupled logic is not translated".to_string());
    }
    let mixed = |high_ohms, low_ohms, edge| Family {
        ratio: 0.0,
        volts: 1.4,
        high_ohms,
        low_ohms,
        edge,
        ..CMOS
    };
    let bipolar = |high_ohms, low_ohms, pull, edge| Family {
        high_ohms,
        low_ohms,
        pull: Some(pull),
        edge,
        ..TTL
    };
    let mut found = if name.starts_with("HCT") || name.starts_with("AHCT") {
        mixed(45.0, 40.0, 5e-9)
    } else if name.starts_with("ACT") || name.starts_with("FCT") || name.starts_with("VHCT") {
        mixed(14.0, 12.0, 2e-9)
    } else if name.starts_with("ABT") || name.starts_with("LVT") || name.starts_with("BCT") {
        Family {
            below: 1.0,
            ..mixed(25.0, 7.0, 2e-9)
        }
    } else if ["HC", "AHC", "VHC"].iter().any(|f| name.starts_with(f)) {
        CMOS
    } else if ["AC", "LVC", "ALVC", "AUC", "AUP", "LCX", "LV"]
        .iter()
        .any(|f| name.starts_with(f))
    {
        Family {
            high_ohms: 14.0,
            low_ohms: 12.0,
            edge: 2e-9,
            ..CMOS
        }
    } else if name.starts_with("4000") || name.starts_with("CD4") {
        Family {
            high_ohms: 500.0,
            low_ohms: 400.0,
            edge: 5e-8,
            ..CMOS
        }
    } else if name.starts_with("ALS") {
        bipolar(60.0, 15.0, 50e3, 3e-9)
    } else if name.starts_with("AS") {
        bipolar(30.0, 8.0, 20e3, 2e-9)
    } else if name.starts_with("LS") {
        bipolar(110.0, 20.0, 20e3, 6e-9)
    } else if name.starts_with('S') && !name.starts_with("STD") && !name.starts_with("STM") {
        bipolar(50.0, 10.0, 2.8e3, 3e-9)
    } else if name == "F" || name.starts_with("F_") {
        bipolar(45.0, 8.0, 10e3, 2.5e-9)
    } else if name.starts_with("STD") || name == "H" || name.starts_with("H_") {
        bipolar(130.0, 15.0, 4e3, 8e-9)
    } else {
        CMOS
    };
    found.open = name.ends_with("_OC") || name.ends_with("_OD");
    if name.ends_with("_ST") {
        found.schmitt = if found.ratio > 0.0 { 0.1 } else { 0.08 };
    }
    Ok(found)
}

/// A function of logic signals.
#[derive(Debug, Clone, PartialEq)]
enum Logic {
    Fixed(bool),
    Net(String),
    Not(Box<Logic>),
    All(Vec<Logic>),
    Any(Vec<Logic>),
    Odd(Vec<Logic>),
}

impl Logic {
    fn nets(&self, found: &mut BTreeSet<String>) {
        match self {
            Self::Fixed(_) => {}
            Self::Net(n) => {
                found.insert(n.clone());
            }
            Self::Not(a) => a.nets(found),
            Self::All(l) | Self::Any(l) | Self::Odd(l) => l.iter().for_each(|a| a.nets(found)),
        }
    }

    fn value(&self, is: &dyn Fn(&str) -> bool) -> bool {
        match self {
            Self::Fixed(v) => *v,
            Self::Net(n) => is(n),
            Self::Not(a) => !a.value(is),
            Self::All(l) => l.iter().all(|a| a.value(is)),
            Self::Any(l) => l.iter().any(|a| a.value(is)),
            Self::Odd(l) => l.iter().filter(|a| a.value(is)).count() % 2 == 1,
        }
    }

    fn with(self, names: &BTreeMap<String, Logic>) -> Self {
        let all = |l: Vec<Self>| l.into_iter().map(|a| a.with(names)).collect();
        match self {
            Self::Net(n) => names.get(&n).cloned().unwrap_or(Self::Net(n)),
            Self::Not(a) => Self::Not(Box::new(a.with(names))),
            Self::All(l) => Self::All(all(l)),
            Self::Any(l) => Self::Any(all(l)),
            Self::Odd(l) => Self::Odd(all(l)),
            fixed @ Self::Fixed(_) => fixed,
        }
    }

    fn not(self) -> Self {
        Self::Not(Box::new(self))
    }
}

type Join = fn(Vec<Logic>) -> Logic;

/// How a signal is put on its net.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drive {
    family: Family,
    /// It can let go of the net.
    lets_go: bool,
}

#[derive(Debug)]
struct Driver {
    /// Digital net with the value.
    value: String,
    /// Digital net that is high while it drives.
    enable: Option<String>,
    drive: Drive,
}

/// The digital side of one part.
#[derive(Debug, Default)]
pub(super) struct Digital {
    lines: Vec<String>,
    /// Nets that something reads, with the family of the reader.
    read: BTreeMap<String, Family>,
    driven: BTreeMap<String, Vec<Driver>>,
    /// Resistors to one of the supplies.
    pulls: Vec<(String, bool)>,
    models: BTreeMap<String, String>,
    supply: Option<(String, String)>,
    zero: bool,
    count: usize,
}

impl Digital {
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.driven.is_empty()
    }

    fn fresh(&mut self) -> String {
        self.count += 1;
        format!("pd{}", self.count)
    }

    /// Name of a model of this kind, defined once.
    fn model(&mut self, text: &str) -> String {
        let next = self.models.len() + 1;
        self.models
            .entry(text.to_string())
            .or_insert_with(|| format!("pdm{next}"))
            .clone()
    }

    fn input(&mut self, net: &str, family: Family) -> String {
        let low = net.to_ascii_lowercase();
        let entry = self.read.entry(low.clone()).or_insert(family);
        if family.schmitt > 0.0 {
            *entry = family;
        }
        digital_net(&low)
    }

    fn low(&mut self) -> String {
        self.zero = true;
        "pd_zero".to_string()
    }

    /// Lines that give `out` the value of an expression after a delay.
    fn logic(&mut self, expr: &Logic, out: &str, rise: f64, fall: f64, family: Family) {
        let mut nets = BTreeSet::new();
        expr.nets(&mut nets);
        if nets.len() > WIDEST {
            // Too wide for one table: work out the parts of it first.
            let (parts, build): (_, Join) = match expr {
                Logic::All(l) => (l, Logic::All),
                Logic::Any(l) => (l, Logic::Any),
                Logic::Odd(l) => (l, Logic::Odd),
                Logic::Not(a) => {
                    let inner = self.fresh();
                    self.logic(a, &inner, NONE, NONE, family);
                    let kind = format!(
                        "d_inverter(rise_delay={rise:e} fall_delay={fall:e} input_load=1e-14)"
                    );
                    let model = self.model(&kind);
                    self.lines.push(format!("Apd_{out} {inner} {out} {model}"));
                    return;
                }
                _ => return,
            };
            let groups: Vec<Logic> = parts.chunks(WIDEST).map(|c| build(c.to_vec())).collect();
            let groups = if groups.len() > 1 {
                groups
            } else {
                parts.clone()
            };
            let mut inner = Vec::new();
            for part in groups {
                if let Logic::Net(n) = &part {
                    inner.push(self.input(n, family));
                    continue;
                }
                let net = self.fresh();
                self.logic(&part, &net, NONE, NONE, family);
                inner.push(net);
            }
            let kind = match expr {
                Logic::All(_) => "d_and",
                Logic::Any(_) => "d_or",
                _ => "d_xor",
            };
            let model = self.model(&format!(
                "{kind}(rise_delay={rise:e} fall_delay={fall:e} input_load=1e-14)"
            ));
            self.lines
                .push(format!("Apd_{out} [{}] {out} {model}", inner.join(" ")));
            return;
        }
        let nets: Vec<String> = nets.into_iter().collect();
        let mut table = String::new();
        for row in 0..1_usize << nets.len() {
            let is = |n: &str| {
                nets.iter()
                    .position(|m| m == n)
                    .is_some_and(|i| row >> i & 1 == 1)
            };
            table.push(if expr.value(&is) { '1' } else { '0' });
        }
        let mut inputs: Vec<String> = nets.iter().map(|n| self.input(n, family)).collect();
        if inputs.is_empty() {
            table = table.repeat(2);
            inputs.push(self.low());
        }
        let kind = match (inputs.len(), table.as_str()) {
            (1, "01") => "d_buffer".to_string(),
            (1, "10") => "d_inverter".to_string(),
            _ => "d_lut".to_string(),
        };
        let mut text = format!("{kind}(rise_delay={rise:e} fall_delay={fall:e} input_load=1e-14");
        let mut list = inputs.join(" ");
        if kind == "d_lut" {
            let _ = write!(text, " table_values=\"{table}\"");
            list = format!("[{list}]");
        }
        text.push(')');
        let model = self.model(&text);
        self.lines.push(format!("Apd_{out} {list} {out} {model}"));
    }

    fn drives(&mut self, net: &str, value: String, enable: Option<String>, family: Family) {
        let lets_go = enable.is_some() || family.open;
        self.driven
            .entry(net.to_ascii_lowercase())
            .or_default()
            .push(Driver {
                value,
                enable,
                drive: Drive { family, lets_go },
            });
    }

    /// Lines of the digital side, given the nodes that analog elements and pins touch.
    pub fn finish(mut self, analog: &BTreeSet<String>) -> Vec<String> {
        let (power, ground) = self
            .supply
            .clone()
            .unwrap_or(("0".to_string(), "0".to_string()));
        let mut lines = std::mem::take(&mut self.lines);
        let nets: BTreeSet<String> = self
            .read
            .keys()
            .chain(self.driven.keys())
            .chain(self.pulls.iter().map(|(n, _)| n))
            .cloned()
            .collect();
        let sides = self.model("adc_bridge(in_low=0 in_high=0 rise_delay=1e-12 fall_delay=1e-12)");
        for net in nets {
            let drivers = self.driven.remove(&net).unwrap_or_default();
            let read = self.read.get(&net).copied();
            let shared = drivers.len() > 1 || drivers.iter().any(|d| d.drive.lets_go);
            let digital = digital_net(&net);
            if let Some(level) = fixed(&net) {
                let kind = if level {
                    "d_pullup(load=1e-14)"
                } else {
                    "d_pulldown(load=1e-14)"
                };
                let model = self.model(kind);
                lines.push(format!("Apdc_{digital} {digital} {model}"));
                continue;
            }
            let outside = analog.contains(&net) || shared || drivers.is_empty();
            for (i, driver) in drivers.iter().enumerate() {
                if !shared && read.is_some() {
                    let model =
                        self.model("d_buffer(rise_delay=1e-12 fall_delay=1e-12 input_load=1e-14)");
                    lines.push(format!("Apdr_{digital} {} {digital} {model}", driver.value));
                }
                if !outside {
                    continue;
                }
                let f = driver.drive.family;
                let half = f.edge;
                let model = self.model(&format!(
                    "dac_bridge(out_low=0 out_high=1 out_undef=0.5 t_rise={half:e} t_fall={half:e} input_load=1e-14)"
                ));
                let (x, e) = (format!("pdx{i}_{digital}"), format!("pde{i}_{digital}"));
                lines.push(format!(
                    "Apdo{i}_{digital} [{}] [{x}] {model}",
                    driver.value
                ));
                let mut on = String::from("1");
                if let Some(enable) = &driver.enable {
                    lines.push(format!("Apdq{i}_{digital} [{enable}] [{e}] {model}"));
                    on = format!("v({e})");
                }
                if f.open {
                    on = format!("{on}*(1-v({x}))");
                }
                let high = if f.below > 0.0 {
                    format!("max(v({power},{ground})-{},0)", f.below)
                } else {
                    format!("v({power},{ground})")
                };
                lines.push(format!(
                    "Bpdo{i}_{digital} {net} {ground} I=({on}*(v({net},{ground})-{low}*(1-v({x}))-{high}*v({x}))/({}+{:e}*v({x})))",
                    f.low_ohms,
                    f.high_ohms - f.low_ohms,
                    low = f.low,
                ));
            }
            if shared && !analog.contains(&net) {
                // Nobody outside holds this net while its drivers let go.
                lines.push(format!("Rpdh_{digital} {net} {ground} 1e8"));
            }
            for (_, up) in self.pulls.iter().filter(|(n, _)| *n == net) {
                let to = if *up { &power } else { &ground };
                lines.push(format!("Rpdp_{digital} {net} {to} 5e3"));
            }
            let Some(f) = read.filter(|_| shared || drivers.is_empty()) else {
                continue;
            };
            lines.push(format!("Cpdi_{digital} {net} {ground} 5e-12"));
            match f.pull {
                Some(r) => lines.push(format!("Rpdi_{digital} {net} {power} {r:e}")),
                None => lines.push(format!("Rpdi_{digital} {net} {ground} 1e9")),
            }
            let level = |shift: f64| {
                format!(
                    "v({net},{ground})-({:e}*v({power},{ground})+{:e})",
                    f.ratio + shift,
                    f.volts
                )
            };
            if f.schmitt > 0.0 {
                let (hi, lo) = (format!("pdh_{digital}"), format!("pdl_{digital}"));
                lines.push(format!("Bpdh_{digital} a{hi} 0 V=({})", level(f.schmitt)));
                lines.push(format!("Bpdl_{digital} a{lo} 0 V=({})", level(-f.schmitt)));
                lines.push(format!("Apdi_{digital} [a{hi} a{lo}] [{hi} {lo}] {sides}"));
                let latch = self.model(LATCH);
                let zero = self.low();
                lines.push(format!(
                    "Apds_{digital} {zero} {zero} {hi} ~{lo} {digital} null {latch}"
                ));
            } else {
                lines.push(format!("Bpdi_{digital} pda_{digital} 0 V=({})", level(0.0)));
                lines.push(format!(
                    "Apdi_{digital} [pda_{digital}] [{digital}] {sides}"
                ));
            }
        }
        if self.zero {
            let model = self.model("d_pulldown(load=1e-14)");
            lines.push(format!("Apd_zero pd_zero {model}"));
        }
        for (text, name) in &self.models {
            lines.push(format!(".model {name} {text}"));
        }
        lines
    }
}

const LATCH: &str = "d_dlatch(data_delay=1e-12 enable_delay=1e-12 set_delay=1e-12 reset_delay=1e-12 rise_delay=1e-12 fall_delay=1e-12 ic=0)";

fn digital_net(net: &str) -> String {
    format!("pdn_{net}")
}

/// `$D_HI` and `$D_LO`, by their names once translated.
fn fixed(net: &str) -> Option<bool> {
    match net {
        "_x24d_hi" => Some(true),
        "_x24d_lo" => Some(false),
        _ => None,
    }
}

const NOT_CONNECTED: &str = "_x24d_nc";

/// Words of a `U` line: kind, numbers in brackets, and the rest.
struct Head<'a> {
    kind: String,
    numbers: Vec<usize>,
    rest: &'a str,
}

impl<'a> Head<'a> {
    fn read(text: &'a str) -> Outcome<Self> {
        let rest = text
            .trim_start()
            .split_once(char::is_whitespace)
            .map_or("", |(_, r)| r.trim_start());
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '(')
            .unwrap_or(rest.len());
        let kind = rest[..end].to_ascii_lowercase();
        let mut rest = rest[end..].trim_start();
        let mut numbers = Vec::new();
        if let Some((inside, tail)) = rest.strip_prefix('(').and_then(|r| r.split_once(')')) {
            for word in inside
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|w| !w.is_empty())
            {
                numbers.push(
                    word.parse()
                        .map_err(|_| format!("`({inside})` is not understood"))?,
                );
            }
            rest = tail;
        }
        Ok(Self {
            kind,
            numbers,
            rest,
        })
    }

    fn number(&self, at: usize) -> Outcome<usize> {
        let n = self
            .numbers
            .get(at)
            .copied()
            .ok_or(format!("`{}` needs a number", self.kind))?;
        if n == 0 || n > 256 {
            return Err(format!("`{}` with {n} inputs", self.kind));
        }
        Ok(n)
    }
}

/// Translate a `U` element of the vendor dialect or an `A` element of the freeware dialect.
pub(super) fn element(part: &mut Part<'_>, text: &str) -> Outcome<Vec<String>> {
    match text.chars().next().unwrap_or(' ').to_ascii_lowercase() {
        'u' => {
            device(part, text)?;
            Ok(Vec::new())
        }
        'a' => gate(part, text),
        other => Err(format!(
            "the digital interface `{}` is not translated",
            other.to_ascii_uppercase()
        )),
    }
}

#[allow(clippy::too_many_lines)]
fn device(part: &mut Part<'_>, text: &str) -> Outcome<()> {
    let head = Head::read(text)?;
    let kind = head.kind.clone();
    if kind == "constraint" {
        // It reports times that are too short, and changes no signal.
        return Ok(());
    }
    let low = head.rest.to_ascii_lowercase();
    let body = [
        "logic:",
        "pindly:",
        "boolean:",
        "tristate:",
        "setup_hold:",
        "width:",
        "freq:",
        "general:",
    ]
    .iter()
    .filter_map(|w| low.find(w))
    .min()
    .unwrap_or(head.rest.len());
    let mut words: Vec<String> = tokens(&head.rest[..body])?
        .into_iter()
        .filter(|w| assigned(w).is_none())
        .collect();
    if words.len() < 3 {
        return Err("it is not complete".to_string());
    }
    let nodes: Vec<String> = words.drain(..2).collect();
    let supply = (part.node(&nodes[0]), part.node(&nodes[1]));
    match &part.digital.supply {
        Some(before)
            if before.1 != supply.1
                || (before.0 != supply.0
                    && [&before.0, &supply.0].iter().all(|n| part.is_pin(n))) =>
        {
            return Err("its gates have different supplies".to_string())
        }
        Some(_) => {}
        None => part.digital.supply = Some(supply),
    }
    let io = words.pop().unwrap_or_default();
    let mut family = family(&io)?;
    if let Some(card) = part.find_model(&io).filter(|c| c.kind == "uio") {
        for (name, ohms) in [
            ("drvh", &mut family.high_ohms),
            ("drvl", &mut family.low_ohms),
        ] {
            if let Some(v) = card.value(name).and_then(expr::number).filter(|v| *v > 0.0) {
                *ohms = v.min(1e6);
            }
        }
    }
    let mut net = |i: usize| -> Outcome<String> {
        let word = words.get(i).ok_or("it is not complete")?;
        Ok(part.node(word).to_ascii_lowercase())
    };
    let mut take = |from: usize, count: usize| -> Outcome<Vec<String>> {
        (from..from + count).map(&mut net).collect()
    };
    match kind.as_str() {
        "pullup" | "pulldn" => {
            for n in take(0, head.number(0)?)? {
                part.digital.pulls.push((n, kind == "pullup"));
            }
            return Ok(());
        }
        "logicexp" => {
            let (ins, outs) = (head.number(0)?, head.number(1)?);
            let outs = take(ins, outs)?;
            let timing = words.get(ins + outs.len()).cloned().unwrap_or_default();
            let (rise, fall) = gate_delay(part, &timing);
            return logic_expressions(part, &head.rest[body..], &outs, rise, fall, family);
        }
        "pindly" => {
            let paths = head.number(0)?;
            let enables = head.numbers.get(1).copied().unwrap_or(0);
            let refs = head.numbers.get(2).copied().unwrap_or(0);
            let ins = take(0, paths)?;
            let outs = take(paths + enables + refs, paths)?;
            return pin_delays(part, &head.rest[body..], &ins, &outs, family);
        }
        "stim" => return Err("a stimulus belongs to a test and not to a part".to_string()),
        "rom" | "ram" | "adc" | "dac" | "pland" | "planand" | "plaor" | "planor" | "plaxor"
        | "planxor" | "plandc" | "planandc" | "plaorc" | "planorc" | "plaxorc" | "planxorc" => {
            return Err(format!(
                "a `{}` is not translated",
                kind.to_ascii_uppercase()
            ))
        }
        _ => {}
    }
    let is_flipflop = matches!(kind.as_str(), "jkff" | "dff" | "srff" | "dltch");
    if is_flipflop {
        let n = head.number(0)?;
        let inputs = if matches!(kind.as_str(), "jkff" | "srff") {
            2
        } else {
            1
        };
        let control = take(0, 3)?;
        let data = take(3, inputs * n)?;
        let outs = take(3 + inputs * n, 2 * n)?;
        let timing = words
            .get(3 + inputs * n + 2 * n)
            .cloned()
            .unwrap_or_default();
        flipflops(part, &kind, n, &control, &data, &outs, &timing, family);
        return Ok(());
    }
    // Gates: what they do, how many inputs each has, how many there are, and whether they let go.
    let (base, enabled) = match kind.as_str() {
        "buf3" | "inv3" | "and3" | "nand3" | "or3" | "nor3" | "xor3" | "nxor3" | "ao3" | "oa3"
        | "aoi3" | "oai3" => (kind.trim_end_matches('3'), true),
        "buf3a" | "inv3a" | "and3a" | "nand3a" | "or3a" | "nor3a" | "xor3a" | "nxor3a" => {
            (kind.trim_end_matches("3a"), true)
        }
        "bufa" | "inva" | "anda" | "nanda" | "ora" | "nora" | "xora" | "nxora" => {
            (kind.trim_end_matches('a'), false)
        }
        "dlyline" => ("buf", false),
        other => (other, false),
    };
    let array = kind.ends_with('a') && !matches!(base, "oa");
    let (wide, count) = match base {
        "buf" | "inv" => (1, if array { head.number(0)? } else { 1 }),
        "xor" | "nxor" => (2, if array { head.number(0)? } else { 1 }),
        "and" | "nand" | "or" | "nor" => (head.number(0)?, if array { head.number(1)? } else { 1 }),
        "ao" | "oa" | "aoi" | "oai" => (head.number(0)? * head.number(1)?, 1),
        _ => {
            return Err(format!(
                "the digital element `{}` is not known",
                kind.to_ascii_uppercase()
            ))
        }
    };
    let ins = take(0, wide * count)?;
    let enable = if enabled {
        Some(take(wide * count, 1)?.remove(0))
    } else {
        None
    };
    let from = wide * count + usize::from(enabled);
    let outs = take(from, count)?;
    let timing = words.get(from + count).cloned().unwrap_or_default();
    let (rise, fall) = gate_delay(part, &timing);
    for (i, out) in outs.iter().enumerate() {
        let list: Vec<Logic> = ins[i * wide..(i + 1) * wide]
            .iter()
            .map(|n| Logic::Net(n.clone()))
            .collect();
        let grouped = |inner: fn(Vec<Logic>) -> Logic, size: usize| -> Vec<Logic> {
            list.chunks(size.max(1))
                .map(|c| inner(c.to_vec()))
                .collect()
        };
        let size = head.numbers.first().copied().unwrap_or(1);
        let function = match base {
            "buf" => list[0].clone(),
            "inv" => list[0].clone().not(),
            "and" => Logic::All(list),
            "nand" => Logic::All(list).not(),
            "or" => Logic::Any(list),
            "nor" => Logic::Any(list).not(),
            "xor" => Logic::Odd(list),
            "nxor" => Logic::Odd(list).not(),
            "ao" => Logic::Any(grouped(Logic::All, size)),
            "aoi" => Logic::Any(grouped(Logic::All, size)).not(),
            "oa" => Logic::All(grouped(Logic::Any, size)),
            _ => Logic::All(grouped(Logic::Any, size)).not(),
        };
        let value = part.digital.fresh();
        part.digital.logic(&function, &value, rise, fall, family);
        let open = match &enable {
            Some(net) => {
                let inner = part.digital.fresh();
                part.digital
                    .logic(&Logic::Net(net.clone()), &inner, rise, fall, family);
                Some(inner)
            }
            None => None,
        };
        put(part, out, value, open, family);
    }
    Ok(())
}

fn put(part: &mut Part<'_>, net: &str, value: String, enable: Option<String>, family: Family) {
    if net != NOT_CONNECTED {
        part.digital.drives(net, value, enable, family);
    }
}

/// Typical value of a time in a timing model, of which any may be missing.
fn typical(shortest: Option<f64>, usual: Option<f64>, longest: Option<f64>) -> Option<f64> {
    let known = |v: Option<f64>| v.filter(|v| *v >= 0.0);
    known(usual).or_else(|| match (known(shortest), known(longest)) {
        (Some(a), Some(b)) => Some((a + b) / 2.0),
        (None, Some(b)) => Some(b * TYPICAL_OF_LONGEST),
        (Some(a), None) => Some(a * TYPICAL_OF_SHORTEST),
        (None, None) => None,
    })
}

fn time(part: &Part<'_>, model: &str, name: &str) -> Option<f64> {
    let card = part.find_model(model)?;
    let get = |end: &str| {
        card.value(&format!("{name}{end}"))
            .and_then(|v| expr::number(unquoted(v)))
    };
    typical(get("mn"), get("ty"), get("mx"))
}

fn gate_delay(part: &Part<'_>, model: &str) -> (f64, f64) {
    let rise = time(part, model, "tplh").or_else(|| time(part, model, "dly"));
    let fall = time(part, model, "tphl").or_else(|| time(part, model, "dly"));
    let either = |a: Option<f64>, b: Option<f64>| a.or(b).unwrap_or(0.0).max(NONE);
    (either(rise, fall), either(fall, rise))
}

#[allow(clippy::too_many_arguments)]
fn flipflops(
    part: &mut Part<'_>,
    kind: &str,
    count: usize,
    control: &[String],
    data: &[String],
    outs: &[String],
    timing: &str,
    family: Family,
) {
    let (from_clock, from_reset) = if matches!(kind, "srff" | "dltch") {
        ("tpgq", "tppcq")
    } else {
        ("tpclkq", "tppcq")
    };
    let delay = |stem: &str| {
        let up = time(part, timing, &format!("{stem}lh"));
        let down = time(part, timing, &format!("{stem}hl"));
        (
            up.or(down).unwrap_or(0.0).max(NONE),
            down.or(up).unwrap_or(0.0).max(NONE),
        )
    };
    let clock = delay(from_clock);
    let direct = delay(from_reset);
    let through = if matches!(kind, "srff" | "dltch") {
        delay("tpdq")
    } else {
        clock
    };
    let digital = &mut part.digital;
    // Active low inputs that are never used are tied high.
    let quiet = |net: &String, digital: &mut Digital| {
        if fixed(net) == Some(true) {
            "null".to_string()
        } else {
            format!("~{}", digital.input(net, family))
        }
    };
    let set = quiet(&control[0], digital);
    let reset = quiet(&control[1], digital);
    let gate = digital.input(&control[2], family);
    // The delay from the clock may differ for the two edges, which the elements have as a rise and a
    // fall time on top of it.
    let base = clock.0.min(clock.1).min(direct.0.min(direct.1));
    let base = (base / 2.0).max(NONE);
    let (rise, fall) = ((clock.0 - base).max(NONE), (clock.1 - base).max(NONE));
    let extra = |v: f64| (v - rise.min(fall)).max(NONE);
    let shared = format!(
        "set_delay={:e} reset_delay={:e} rise_delay={rise:e} fall_delay={fall:e} ic=0",
        extra(direct.0),
        extra(direct.1)
    );
    for i in 0..count {
        let (q, qb) = (digital.fresh(), digital.fresh());
        let line = match kind {
            "dff" => {
                let model = digital.model(&format!("d_dff(clk_delay={base:e} {shared})"));
                let d = digital.input(&data[i], family);
                format!("Apd_{q} {d} {gate} {set} {reset} {q} {qb} {model}")
            }
            "jkff" => {
                let model = digital.model(&format!("d_jkff(clk_delay={base:e} {shared})"));
                let j = digital.input(&data[i], family);
                let k = digital.input(&data[count + i], family);
                format!("Apd_{q} {j} {k} ~{gate} {set} {reset} {q} {qb} {model}")
            }
            "dltch" => {
                let model = digital.model(&format!(
                    "d_dlatch(data_delay={:e} enable_delay={base:e} {shared})",
                    extra(through.0.max(through.1))
                ));
                let d = digital.input(&data[i], family);
                format!("Apd_{q} {d} {gate} {set} {reset} {q} {qb} {model}")
            }
            _ => {
                let model = digital.model(&format!(
                    "d_srlatch(sr_delay={:e} enable_delay={base:e} {shared})",
                    extra(through.0.max(through.1))
                ));
                let s = digital.input(&data[i], family);
                let r = digital.input(&data[count + i], family);
                format!("Apd_{q} {s} {r} {gate} {set} {reset} {q} {qb} {model}")
            }
        };
        digital.lines.push(line);
        for (net, value) in [(&outs[i], q), (&outs[count + i], qb)] {
            if net != NOT_CONNECTED {
                digital.drives(net, value, None, family);
            }
        }
    }
}

/// `name = { ... }` one after the other. Several names may share one value.
fn statements(text: &str) -> Outcome<Vec<(Vec<String>, String)>> {
    let mut out = Vec::new();
    let mut rest = text.trim();
    while let Some((names, tail)) = rest.split_once('=') {
        let tail = tail.trim_start();
        let (value, after) = if tail.starts_with('{') {
            let mut depth = 0_i32;
            let end = tail
                .char_indices()
                .find(|(_, c)| {
                    depth += i32::from(*c == '{') - i32::from(*c == '}');
                    depth == 0
                })
                .ok_or("`}` is missing")?
                .0;
            (&tail[1..end], &tail[end + 1..])
        } else {
            tail.split_once(char::is_whitespace).unwrap_or((tail, ""))
        };
        out.push((
            names.split_whitespace().map(ToString::to_string).collect(),
            value.trim().to_string(),
        ));
        rest = after.trim();
    }
    Ok(out)
}

fn logic_expressions(
    part: &mut Part<'_>,
    text: &str,
    outs: &[String],
    rise: f64,
    fall: f64,
    family: Family,
) -> Outcome<()> {
    let text = text.split_once(':').map_or("", |(_, t)| t);
    let mut known: BTreeMap<String, Logic> = BTreeMap::new();
    let mut left: BTreeSet<&String> = outs.iter().collect();
    for (names, value) in statements(text)? {
        let read = LogicReader::read(&value, part)?;
        for name in names {
            let name = part.node(&name).to_ascii_lowercase();
            let mut nets = BTreeSet::new();
            let function = read.clone().with(&known);
            function.nets(&mut nets);
            if left.remove(&name) {
                let value = part.digital.fresh();
                part.digital.logic(&function, &value, rise, fall, family);
                put(part, &name, value, None, family);
                // What follows may use the output by its name, and has it without the delay.
                known.insert(name, function);
            } else if nets.len() > WIDEST {
                // A long expression in between is worked out once.
                let value = part.digital.fresh();
                part.digital.logic(&function, &value, NONE, NONE, family);
                let net = format!("{value}_net");
                put(part, &net, value, None, family);
                known.insert(name, Logic::Net(net));
            } else {
                known.insert(name, function);
            }
        }
    }
    match left.into_iter().next() {
        Some(name) => Err(format!("`{name}` has no expression")),
        None => Ok(()),
    }
}

struct LogicReader<'a, 'b> {
    words: Vec<String>,
    at: usize,
    part: &'a Part<'b>,
}

impl<'a, 'b> LogicReader<'a, 'b> {
    fn read(text: &str, part: &'a Part<'b>) -> Outcome<Logic> {
        let mut words = Vec::new();
        let mut now = String::new();
        for c in text.chars().chain(std::iter::once(' ')) {
            if c.is_whitespace() || matches!(c, '(' | ')' | '~' | '&' | '|' | '^') {
                if !now.is_empty() {
                    words.push(std::mem::take(&mut now));
                }
                if !c.is_whitespace() {
                    words.push(c.to_string());
                }
            } else {
                now.push(c);
            }
        }
        let mut reader = Self { words, at: 0, part };
        let expr = reader.level(0, 0)?;
        match reader.words.get(reader.at) {
            Some(w) => Err(format!("`{w}` is not part of a logic expression")),
            None => Ok(expr),
        }
    }

    fn level(&mut self, binds: usize, depth: usize) -> Outcome<Logic> {
        if depth > 200 {
            return Err("it is nested too deeply".to_string());
        }
        let Some(sign) = ["|", "^", "&"].get(binds) else {
            return self.atom(depth);
        };
        let mut list = vec![self.level(binds + 1, depth + 1)?];
        while self.words.get(self.at).is_some_and(|w| w == sign) {
            self.at += 1;
            list.push(self.level(binds + 1, depth + 1)?);
        }
        Ok(match (list.len(), binds) {
            (1, _) => list.remove(0),
            (_, 0) => Logic::Any(list),
            (_, 1) => Logic::Odd(list),
            _ => Logic::All(list),
        })
    }

    fn atom(&mut self, depth: usize) -> Outcome<Logic> {
        let word = self
            .words
            .get(self.at)
            .cloned()
            .ok_or("it ends too early")?;
        self.at += 1;
        match word.as_str() {
            "~" => Ok(self.atom(depth + 1)?.not()),
            "(" => {
                let inner = self.level(0, depth + 1)?;
                if self.words.get(self.at).is_some_and(|w| w == ")") {
                    self.at += 1;
                    Ok(inner)
                } else {
                    Err("`)` is missing".to_string())
                }
            }
            ")" | "&" | "|" | "^" => Err(format!("`{word}` is out of place")),
            "'0" => Ok(Logic::Fixed(false)),
            "'1" => Ok(Logic::Fixed(true)),
            _ => {
                let net = self.part.node(&word).to_ascii_lowercase();
                Ok(fixed(&net).map_or(Logic::Net(net), Logic::Fixed))
            }
        }
    }
}

/// Delays from the pins of a part to its outputs. They depend on which pin changed, which the longest
/// of the typical ones stands for.
fn pin_delays(
    part: &mut Part<'_>,
    text: &str,
    ins: &[String],
    outs: &[String],
    family: Family,
) -> Outcome<()> {
    let sections = [
        "pindly:",
        "tristate:",
        "boolean:",
        "setup_hold:",
        "width:",
        "freq:",
        "general:",
    ];
    let low = text.to_ascii_lowercase();
    let mut marks: Vec<(usize, &str)> = sections
        .iter()
        .flat_map(|s| low.match_indices(s).map(|(i, _)| (i, *s)))
        .collect();
    marks.sort_unstable();
    let mut left: BTreeSet<&String> = outs.iter().collect();
    for (i, (from, section)) in marks.iter().enumerate() {
        let end = marks.get(i + 1).map_or(text.len(), |m| m.0);
        if !matches!(*section, "pindly:" | "tristate:") {
            continue;
        }
        let mut enable: Option<Logic> = None;
        for (names, value) in statements(&text[from + section.len()..end])? {
            let first = names
                .first()
                .map(|n| n.to_ascii_lowercase())
                .unwrap_or_default();
            if first == "enable" {
                let high = names.get(1).map_or(true, |n| n.eq_ignore_ascii_case("hi"));
                let read = LogicReader::read(&value, part)?;
                enable = Some(if high { read } else { read.not() });
                continue;
            }
            let times = PinTimes::read(&value)?;
            for name in names {
                let name = part.node(&name).to_ascii_lowercase();
                let Some(at) = outs.iter().position(|o| *o == name) else {
                    return Err(format!("`{name}` is no output"));
                };
                left.remove(&name);
                let value = part.digital.fresh();
                let input = Logic::Net(ins[at].clone());
                part.digital
                    .logic(&input, &value, times.rise, times.fall, family);
                let open = enable.as_ref().map(|e| {
                    let net = part.digital.fresh();
                    part.digital.logic(e, &net, times.on, times.off, family);
                    net
                });
                put(part, &name, value, open, family);
            }
        }
    }
    match left.into_iter().next() {
        Some(name) => Err(format!("`{name}` has no delay")),
        None => Ok(()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct PinTimes {
    rise: f64,
    fall: f64,
    on: f64,
    off: f64,
}

impl PinTimes {
    fn read(text: &str) -> Outcome<Self> {
        let mut cases: Vec<(String, f64)> = Vec::new();
        let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        let low = compact.to_ascii_lowercase();
        let inside = low
            .strip_prefix("case(")
            .and_then(|t| t.strip_suffix(')'))
            .unwrap_or(&low);
        let mut condition = String::new();
        for word in split_commas(inside) {
            match word
                .strip_prefix("delay(")
                .and_then(|d| d.strip_suffix(')'))
            {
                Some(times) => {
                    let t: Vec<Option<f64>> = times.split(',').map(expr::number).collect();
                    let at = |i: usize| t.get(i).copied().flatten();
                    let value = typical(at(0), at(1), at(2)).unwrap_or(0.0);
                    cases.push((std::mem::take(&mut condition), value));
                }
                None => condition = word,
            }
        }
        if cases.is_empty() {
            return Err("a pin delay is not understood".to_string());
        }
        let longest = |marks: &[&str]| -> f64 {
            let mut found: Option<f64> = None;
            for (condition, delay) in &cases {
                let named = marks.iter().any(|m| condition.contains(m));
                if named || !condition.contains("trn_") {
                    found = Some(found.map_or(*delay, |f| f.max(*delay)));
                }
                // A case for just this edge is the last that counts for it.
                if marks.contains(&condition.as_str()) {
                    break;
                }
            }
            found
                .unwrap_or_else(|| cases.iter().map(|c| c.1).fold(0.0, f64::max))
                .max(NONE)
        };
        Ok(Self {
            rise: longest(&["trn_lh"]),
            fall: longest(&["trn_hl"]),
            on: longest(&["trn_zh", "trn_zl"]),
            off: longest(&["trn_hz", "trn_lz"]),
        })
    }
}

fn split_commas(text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut depth = 0_i32;
    for c in text.chars() {
        depth += i32::from(c == '(') - i32::from(c == ')');
        if c == ',' && depth == 0 {
            out.push(String::new());
        } else if let Some(last) = out.last_mut() {
            last.push(c);
        }
    }
    out
}

/// Gates of the freeware dialect. They have eight terminals: five inputs, the inverted output, the output and
/// the common one that all the others refer to.
#[allow(clippy::too_many_lines)]
fn gate(part: &mut Part<'_>, text: &str) -> Outcome<Vec<String>> {
    let words = tokens(text)?;
    if words.len() < 10 {
        return Err("it is not complete".to_string());
    }
    let name = expr::safe_name(&words[0]);
    let pins: Vec<String> = words[1..9].iter().map(|n| part.node(n)).collect();
    let common = pins[7].clone();
    let kind = words[9].to_ascii_lowercase();
    let mut set: BTreeMap<String, String> = BTreeMap::new();
    for word in &words[10..] {
        let (n, v) = assigned(word).ok_or(format!("`{word}` is not understood"))?;
        set.insert(n, v);
    }
    let known = [
        "vhigh", "vlow", "trise", "tfall", "tau", "cout", "rout", "rhigh", "rlow", "td", "ref",
        "vt", "vh", "tripdt", "tripdv", "ic", "cycles", "duty",
    ];
    if let Some(n) = set.keys().find(|n| !known.contains(&n.as_str())) {
        return Err(format!("`{n}` is not known for a gate"));
    }
    let value = |n: &str, otherwise: &str| -> Outcome<String> {
        set.get(n)
            .map_or_else(|| Ok(otherwise.to_string()), |v| part.value(v))
    };
    // Only the text between the braces, to be used inside of an expression.
    let inner = |v: String| v.trim_start_matches('{').trim_end_matches('}').to_string();
    let (high, low) = (value("vhigh", "1")?, value("vlow", "0")?);
    let middle = format!("(({})+({}))/2", inner(high.clone()), inner(low.clone()));
    let reference = match set.get("ref") {
        Some(v) => inner(part.value(v)?),
        None => middle.clone(),
    };
    let rise = value("trise", "1e-9")?;
    let fall = value("tfall", &rise)?;
    let delay = match set.get("td") {
        Some(v) => format!("{{max({},1e-12)}}", inner(part.value(v)?)),
        None => "1e-12".to_string(),
    };
    let positive = |v: String| match expr::number(&v) {
        Some(x) if x <= 0.0 => "1e-12".to_string(),
        _ => v,
    };
    let (rise, fall) = (positive(rise), positive(fall));
    let start = value("ic", "0")?;
    let mut out = Vec::new();
    let net = |n: usize| format!("pa_{name}_{n}");
    let model = |what: &str| format!("pam_{name}_{what}");
    let used: Vec<usize> = (0..5).filter(|i| pins[*i] != common).collect();
    let read = |pin: usize, out: &mut Vec<String>| {
        let m = model("in");
        if !out.iter().any(|l| l.starts_with(&format!(".model {m} "))) {
            out.push(format!(
                ".model {m} adc_bridge(in_low={{{reference}}} in_high={{{reference}}} rise_delay=1e-12 fall_delay=1e-12)"
            ));
        }
        out.push(format!(
            "Api_{name}_{pin} [%vd({} {common})] [{}] {m}",
            pins[pin],
            net(pin)
        ));
    };
    let (q, qb) = (net(6), net(5));
    let timing = format!("rise_delay={delay} fall_delay={delay} input_load=1e-14");
    match kind.as_str() {
        "and" | "or" | "xor" | "buf" | "buf1" | "inv" => {
            if used.is_empty() {
                return Err("it has no input".to_string());
            }
            let ins: Vec<String> = used.iter().map(|p| net(*p)).collect();
            for p in &used {
                read(*p, &mut out);
            }
            let (yes, no) = match kind.as_str() {
                _ if ins.len() == 1 => ("d_buffer", "d_inverter"),
                "and" => ("d_and", "d_nand"),
                "xor" => ("d_xor", "d_xnor"),
                _ => ("d_or", "d_nor"),
            };
            let list = if ins.len() == 1 {
                ins[0].clone()
            } else {
                format!("[{}]", ins.join(" "))
            };
            for (at, kind, to, end) in [(6, yes, &q, "q"), (5, no, &qb, "qb")] {
                if pins[at] != common {
                    out.push(format!("Apg_{name}_{end} {list} {to} {}", model(end)));
                    out.push(format!(".model {} {kind}({timing})", model(end)));
                }
            }
        }
        "schmitt" => {
            let middle = match set.get("vt") {
                Some(v) => inner(part.value(v)?),
                None => "0.5".to_string(),
            };
            let half = inner(value("vh", "0")?);
            for (end, sign) in [("hi", "+"), ("lo", "-")] {
                out.push(format!(
                    ".model {} adc_bridge(in_low={{({middle}){sign}({half})}} in_high={{({middle}){sign}({half})}} rise_delay=1e-12 fall_delay=1e-12)",
                    model(end)
                ));
                out.push(format!(
                    "Api_{name}_{end} [%vd({} {})] [pa_{name}_{end}] {}",
                    pins[0],
                    pins[1],
                    model(end)
                ));
            }
            out.push(format!("Apz_{name} pa_{name}_z {}", model("z")));
            out.push(format!(".model {} d_pulldown(load=1e-14)", model("z")));
            out.push(format!(
                "Apg_{name} pa_{name}_z pa_{name}_z pa_{name}_hi ~pa_{name}_lo {q} {qb} {}",
                model("s")
            ));
            out.push(format!(
                ".model {} d_dlatch(data_delay=1e-12 enable_delay=1e-12 set_delay={delay} reset_delay={delay} rise_delay=1e-12 fall_delay=1e-12 ic={start})",
                model("s")
            ));
        }
        "dflop" | "srflop" => {
            let (data, clock) = if kind == "dflop" {
                (Some(0), Some(2))
            } else {
                (None, None)
            };
            let (on, off) = if kind == "dflop" { (3, 4) } else { (0, 1) };
            let wire = |pin: Option<usize>, open: &str, out: &mut Vec<String>| match pin {
                Some(p) if pins[p] != common => {
                    read(p, out);
                    net(p)
                }
                _ => open.to_string(),
            };
            let low = format!("pa_{name}_z");
            let d = wire(data, &low, &mut out);
            let c = wire(clock, &low, &mut out);
            let s = wire(Some(on), "null", &mut out);
            let r = wire(Some(off), "null", &mut out);
            out.push(format!("Apz_{name} {low} {}", model("z")));
            out.push(format!(".model {} d_pulldown(load=1e-14)", model("z")));
            out.push(format!(
                "Apg_{name} {d} {c} {s} {r} {q} {qb} {}",
                model("f")
            ));
            out.push(format!(
                ".model {} d_dff(clk_delay={delay} set_delay={delay} reset_delay={delay} rise_delay=1e-12 fall_delay=1e-12 ic={start})",
                model("f")
            ));
        }
        other => {
            return Err(format!(
                "the element `{}` is not translated",
                other.to_ascii_uppercase()
            ))
        }
    }
    let ohms = match (
        set.get("rout"),
        set.get("rhigh").or_else(|| set.get("rlow")),
    ) {
        (Some(r), _) | (None, Some(r)) => part.value(r)?,
        _ => "1".to_string(),
    };
    let load = match (set.get("cout"), set.get("tau")) {
        (Some(c), _) => Some(part.value(c)?),
        (None, Some(t)) => Some(format!(
            "{{({})/({})}}",
            inner(part.value(t)?),
            inner(ohms.clone())
        )),
        _ => None,
    };
    let mut bridged = false;
    for (at, from) in [(6, &q), (5, &qb)] {
        if pins[at] == common {
            continue;
        }
        if !bridged {
            out.push(format!(
                ".model {} dac_bridge(out_low={low} out_high={high} out_undef={{{middle}}} t_rise={rise} t_fall={fall} input_load=1e-14)",
                model("out")
            ));
            bridged = true;
        }
        out.push(format!(
            "Apo_{name}_{at} [{from}] [pax_{name}_{at}] {}",
            model("out")
        ));
        out.push(format!(
            "Epo_{name}_{at} pay_{name}_{at} {common} pax_{name}_{at} 0 1"
        ));
        out.push(format!(
            "Rpo_{name}_{at} pay_{name}_{at} {} {ohms}",
            pins[at]
        ));
        if let Some(c) = &load {
            out.push(format!("Cpo_{name}_{at} {} {common} {c}", pins[at]));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pin_delay_takes_the_longest_typical_time_of_an_edge() {
        let t = PinTimes::read(
            "CASE( CLEAR, DELAY(-1,19ns,30ns), CLOCK & TRN_LH, DELAY(-1,14ns,22ns), CLOCK & TRN_HL, DELAY(-1,17ns,26ns), DELAY(-1,20ns,31ns))",
        )
        .expect("read");
        assert!((t.rise - 20e-9).abs() < 1e-15 && (t.fall - 20e-9).abs() < 1e-15);
        let t = PinTimes::read(
            "CASE(TRN_LH, DELAY(-1,3ns,-1), TRN_HL, DELAY(1ns,-1,9ns), DELAY(-1,40ns,-1))",
        )
        .expect("read");
        assert!((t.rise - 3e-9).abs() < 1e-15 && (t.fall - 5e-9).abs() < 1e-15);
    }
}
