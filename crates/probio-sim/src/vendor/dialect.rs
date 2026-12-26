//! Elements and models of vendor and freeware, written as ngspice has them.
//!
//! A line that has no counterpart is an error with its reason, and the part that holds it is not
//! simulated. A part with a line left out would give a wrong answer that looks right.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use super::expr::{self, Expr, Place, Scope};
use super::{after_word, first_word, key, laplace, Definition, Kind, Library, Line};

/// Parameters of models that say something about the part and nothing about the simulation.
const REMARKS: &[&str] = &[
    "mfg", "mfr", "type", "vceo", "icrating", "iave", "ipk", "vpk", "irms", "vds", "qg", "ron",
    "lot", "dev", "vp", "diss", "tol", "vis", "vpik",
];

/// Second order effects that ngspice does not have, by the kind of model.
const UNMODELLED: &[(&str, &[&str])] = &[
    ("d", &["ibvl", "nbvl", "tikf", "tbv2"]),
    ("npn", &["bvcbo", "nbvcbo", "bvbe", "ibvbe", "nbvbe"]),
    ("njf", &["isr", "nr", "alpha", "vk"]),
    ("nmos", &["n", "tt", "pbsw", "gdsnoi", "rb"]),
    ("vdmos", &["subthres", "cgso"]),
];

/// Attributes that the freeware dialect puts behind a behavioural source.
const TRAILING: &[&str] = &[
    "tripdt",
    "tripdv",
    "rpar",
    "cpar",
    "rser",
    "ic",
    "laplace",
    "window",
    "nfft",
    "mtol",
    "noiseless",
];

/// Ends the name of a subcircuit that has its optional pins too.
pub(super) const WITH_ALL_PINS: &str = "_allpins";

type Outcome<T> = Result<T, String>;

/// A model with its parameters, in lower case.
#[derive(Debug, Clone)]
pub(super) struct Card {
    pub kind: String,
    pub values: Vec<(String, String)>,
    pub flags: Vec<String>,
}

impl Card {
    pub fn value(&self, name: &str) -> Option<&str> {
        self.values
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn has(&self, name: &str) -> bool {
        self.value(name).is_some()
    }
}

/// Names that hold inside of a subcircuit, or for the whole library.
pub(super) struct Part<'a> {
    pub library: &'a Library,
    pub models: BTreeMap<String, Card>,
    params: BTreeSet<String>,
    functions: BTreeSet<String>,
    pub pins: BTreeSet<String>,
    /// Elements whose current something asks for, and at which of their terminals.
    sensed: BTreeSet<(String, usize)>,
    /// Lines beyond the translated ones: integrals, sense sources, parts of an element.
    pub extra: Vec<String>,
    pub digital: super::digital::Digital,
    count: usize,
    unknown: RefCell<BTreeSet<String>>,
    /// Parameters of models that ngspice does not have.
    ignored: RefCell<BTreeSet<String>>,
}

pub(super) struct Translation {
    pub lines: Vec<String>,
    /// Names that something else has to define.
    pub unknown: BTreeSet<String>,
    /// Parameters of models that ngspice does not have.
    pub ignored: BTreeSet<String>,
}

/// Lines for ngspice of a definition.
///
/// # Errors
/// The line without a counterpart, and why.
pub(super) fn translate(
    library: &Library,
    part: &Definition,
) -> Result<Translation, (Line, String)> {
    let scope = Part::of(library, None);
    let lines = translated(library, part, &scope)?;
    Ok(Translation {
        lines,
        unknown: scope.unknown.into_inner(),
        ignored: scope.ignored.into_inner(),
    })
}

fn translated(
    library: &Library,
    part: &Definition,
    scope: &Part<'_>,
) -> Result<Vec<String>, (Line, String)> {
    let head = &part.lines[0];
    let fails = |why: String| (head.clone(), why);
    match part.kind {
        Kind::Parameter => scope.parameters(after_word(&head.text)).map_err(fails),
        Kind::Function => scope
            .function(after_word(&head.text))
            .map(|l| vec![l])
            .map_err(fails),
        Kind::Model => scope.model(&part.name).map_err(fails),
        Kind::Subcircuit => subcircuit(library, &part.lines, scope),
    }
}

fn subcircuit(
    library: &Library,
    lines: &[Line],
    outer: &Part<'_>,
) -> Result<Vec<String>, (Line, String)> {
    let head = &lines[0];
    let mut part = Part::of(library, Some(outer));
    let header = Header::read(&head.text).map_err(|why| (head.clone(), why))?;
    part.pins = header.pins.iter().map(|p| p.to_ascii_lowercase()).collect();
    part.pins
        .extend(header.optional.iter().map(|(p, _)| p.to_ascii_lowercase()));
    for (name, _) in &header.params {
        part.params.insert(name.to_ascii_lowercase());
    }
    part.learn(&lines[1..]);
    let fails = |line: &Line| {
        let line = line.clone();
        move |why: String| (line.clone(), why)
    };
    let name = crate::sanitize_node_name(&header.name);
    let mut out = Vec::new();
    let mut full = name.clone();
    if !header.optional.is_empty() {
        // Pins that may be left open get a subcircuit around them that connects them.
        full.push_str(WITH_ALL_PINS);
        let pins: Vec<String> = header.pins.iter().map(|p| part.node(p)).collect();
        let (mut head, mut call) = (
            format!(".subckt {name} {}", pins.join(" ")),
            format!("Xall {}", pins.join(" ")),
        );
        for (_, node) in &header.optional {
            call.push(' ');
            call.push_str(&outer.node(node));
        }
        call.push(' ');
        call.push_str(&full);
        for (name, value) in &header.params {
            let name = expr::safe_name(name);
            let value = outer.value(value).map_err(|why| (lines[0].clone(), why))?;
            let _ = write!(head, " {name}={value}");
            let _ = write!(call, " {name}={{{name}}}");
        }
        out.extend([head, call]);
        for (_, node) in &header.optional {
            let node = outer.node(node);
            let supply = format!("Vpb{node} {node} 0 5");
            if node.starts_with("_x24G_") && !out.contains(&supply) {
                out.push(supply);
            }
        }
        out.push(".ends".to_string());
    }
    let mut first = format!(".subckt {full}");
    for pin in header
        .pins
        .iter()
        .chain(header.optional.iter().map(|(p, _)| p))
    {
        first.push(' ');
        first.push_str(&part.node(pin));
    }
    for (name, value) in &header.params {
        let value = outer.value(value).map_err(fails(head))?;
        let _ = write!(first, " {}={value}", expr::safe_name(name));
    }
    let inside = out.len();
    out.push(first);
    let mut i = 1;
    while i < lines.len() {
        let line = &lines[i];
        let word = first_word(&line.text);
        if matches!(word.as_str(), ".subckt" | ".macro") {
            // A subcircuit of its own inside this one.
            let mut depth = 1;
            let mut end = i + 1;
            while end < lines.len() {
                let word = first_word(&lines[end].text);
                depth += usize::from(matches!(word.as_str(), ".subckt" | ".macro"));
                if word.starts_with(".ends") || word == ".eom" {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                end += 1;
            }
            out.extend(subcircuit(library, &lines[i..end], &part)?);
            i = end + 1;
            continue;
        }
        out.extend(part.line(&line.text).map_err(fails(line))?);
        out.append(&mut part.extra);
        i += 1;
    }
    let digital = std::mem::take(&mut part.digital);
    if !digital.is_empty() {
        let mut analog: BTreeSet<String> = part
            .pins
            .iter()
            .map(|p| part.node(p).to_ascii_lowercase())
            .collect();
        for line in &lines[1..] {
            let first = line.text.chars().next().unwrap_or(' ').to_ascii_lowercase();
            if !matches!(first, 'u' | '.') {
                let words = line.text.split(|c: char| {
                    c.is_whitespace() || matches!(c, '(' | ')' | ',' | '{' | '}' | '=')
                });
                analog.extend(
                    words
                        .filter(|w| !w.is_empty())
                        .map(|w| part.node(w).to_ascii_lowercase()),
                );
            }
        }
        out.extend(digital.finish(&analog));
    }
    // The supplies that the vendor dialect has for digital parts, unless a pin brings one: 5 V.
    let supplies: BTreeSet<String> = out[inside..]
        .iter()
        .flat_map(|l| l.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')))
        .map(str::to_ascii_lowercase)
        .filter(|w| w.starts_with("_x24g_"))
        .collect();
    for node in supplies {
        out.push(format!("Vpb{node} {node} 0 5"));
    }
    out.push(".ends".to_string());
    outer
        .unknown
        .borrow_mut()
        .append(&mut part.unknown.into_inner());
    outer
        .ignored
        .borrow_mut()
        .append(&mut part.ignored.into_inner());
    Ok(out)
}

/// Pins of a subcircuit, and those of them that may be left out.
pub(super) fn pins_of(head: &str) -> Option<(Vec<String>, Vec<String>)> {
    let header = Header::read(head).ok()?;
    let optional = header.optional.into_iter().map(|(p, _)| p).collect();
    Some((header.pins, optional))
}

/// Names of the parameters of a subcircuit.
pub(super) fn params_of(head: &str) -> Vec<String> {
    Header::read(head)
        .map(|h| {
            h.params
                .into_iter()
                .map(|(n, _)| n.to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default()
}

struct Header {
    name: String,
    pins: Vec<String>,
    optional: Vec<(String, String)>,
    params: Vec<(String, String)>,
}

impl Header {
    fn read(line: &str) -> Outcome<Self> {
        let rest = without_outer_braces(after_word(line));
        let rest = rest.as_str();
        let low = rest.to_ascii_lowercase();
        let cut = |word: &str| low.find(word).unwrap_or(rest.len());
        let (optional, params, text) = (cut("optional:"), cut("params:"), cut("text:"));
        let upto = |from: usize, marks: &[usize]| {
            marks
                .iter()
                .copied()
                .filter(|m| *m > from)
                .min()
                .unwrap_or(rest.len())
        };
        let ends = [optional, params, text, rest.len()];
        let mut plain = rest[..ends.iter().copied().min().unwrap_or(rest.len())].to_string();
        let mut found = Vec::new();
        // The freeware dialect needs no `PARAMS:`.
        if let Some(at) = first_assignment(&plain) {
            found = assignments(&plain[at..]);
            plain.truncate(at);
        }
        let section = |from: usize, word: &str| {
            if from < rest.len() {
                assignments(&rest[from + word.len()..upto(from, &ends)])
            } else {
                Vec::new()
            }
        };
        found.extend(section(params, "params:"));
        let mut words = plain
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')'))
            .filter(|w| !w.is_empty());
        Ok(Self {
            name: words
                .next()
                .ok_or("the subcircuit has no name")?
                .to_string(),
            pins: words.map(ToString::to_string).collect(),
            optional: section(optional, "optional:"),
            params: found,
        })
    }
}

impl<'a> Part<'a> {
    fn of(library: &'a Library, outer: Option<&Self>) -> Self {
        let named = |kind: Kind| -> BTreeSet<String> {
            library
                .definitions
                .iter()
                .filter(|d| d.kind == kind)
                .map(|d| d.name.to_ascii_lowercase())
                .collect()
        };
        Self {
            library,
            models: outer.map(|o| o.models.clone()).unwrap_or_default(),
            params: outer.map_or_else(|| named(Kind::Parameter), |o| o.params.clone()),
            functions: outer.map_or_else(|| named(Kind::Function), |o| o.functions.clone()),
            pins: BTreeSet::new(),
            sensed: BTreeSet::new(),
            extra: Vec::new(),
            digital: super::digital::Digital::default(),
            count: 0,
            unknown: RefCell::default(),
            ignored: RefCell::default(),
        }
    }

    /// Collect the names that the lines define and the currents that they ask for.
    fn learn(&mut self, lines: &[Line]) {
        let mut depth = 0_usize;
        for line in lines {
            let word = first_word(&line.text);
            if matches!(word.as_str(), ".subckt" | ".macro") {
                depth += 1;
            } else if word.starts_with(".ends") || word == ".eom" {
                depth = depth.saturating_sub(1);
            }
            if depth > 0 {
                continue;
            }
            match word.as_str() {
                ".param" | ".params" => {
                    for (name, _) in parameters(after_word(&line.text)) {
                        let (name, args) = name.split_once('(').unwrap_or((&name, ""));
                        if args.is_empty() {
                            self.params.insert(name.to_ascii_lowercase());
                        } else {
                            self.functions.insert(name.trim().to_ascii_lowercase());
                        }
                    }
                }
                ".func" => {
                    let name = after_word(&line.text).split('(').next().unwrap_or("");
                    self.functions.insert(name.trim().to_ascii_lowercase());
                }
                ".model" => {
                    if let Ok((name, card)) = self.card(&line.text, 0) {
                        self.models.insert(key(&name), card);
                    }
                }
                _ => {}
            }
        }
        for line in lines {
            for (kind, name) in currents_in(&line.text) {
                let at = match kind.as_str() {
                    "ib" | "ig" => 1,
                    "ie" | "is" => 2,
                    _ => 0,
                };
                let voltage = name.starts_with(['v', 'V']);
                if !voltage || at > 0 {
                    self.sensed.insert((name.to_ascii_lowercase(), at));
                }
            }
            let first = line.text.chars().next().unwrap_or(' ').to_ascii_lowercase();
            if matches!(first, 'f' | 'h' | 'w') {
                for name in controlling(&line.text) {
                    if !name.starts_with(['v', 'V']) {
                        self.sensed.insert((name.to_ascii_lowercase(), 0));
                    }
                }
            }
        }
    }

    pub fn is_pin(&self, node: &str) -> bool {
        self.pins
            .iter()
            .any(|p| self.node(p).eq_ignore_ascii_case(node))
    }

    pub fn fresh(&mut self, what: &str) -> String {
        self.count += 1;
        format!("pb{}_{what}", self.count)
    }

    /// Name of a node. Ground is one node everywhere, unless a pin has its name.
    pub fn node(&self, name: &str) -> String {
        let name = name.trim_matches(|c| matches!(c, '[' | ']' | '(' | ')'));
        let low = name.to_ascii_lowercase();
        if low == "0" {
            return "0".to_string();
        }
        if low == "gnd" {
            return if self.pins.contains(&low) {
                "gnd_pin"
            } else {
                "0"
            }
            .to_string();
        }
        if low.starts_with('$') && (low.ends_with("gnd") || low.ends_with("vss")) {
            return "0".to_string();
        }
        // Without this, a node `v+` and an expression with it could not be told apart.
        let safe = expr::safe_name(name);
        if safe.eq_ignore_ascii_case("null") {
            "null_node".to_string()
        } else {
            safe
        }
    }

    /// The voltage source that measures a current.
    fn branch(kind: &str, name: &str) -> String {
        let at = match kind {
            "ib" | "ig" => 1,
            "ie" | "is" => 2,
            _ => 0,
        };
        if at == 0 && name.starts_with(['v', 'V']) {
            expr::safe_name(name)
        } else {
            sense_name(name, at)
        }
    }

    pub fn write(&mut self, expr: &Expr, place: Place) -> Outcome<String> {
        let prefix = if place == Place::Source {
            self.fresh("")
        } else {
            String::new()
        };
        let (text, integrals) = {
            let node = |n: &str| self.node(n);
            let branch = Self::branch;
            let mut scope = Scope {
                params: &self.params,
                functions: &self.functions,
                node: &node,
                branch: &branch,
                integrals: Vec::new(),
                prefix,
                unknown: &self.unknown,
            };
            (expr.write(place, &mut scope)?, scope.integrals)
        };
        for (node, inside) in integrals {
            // A current into a farad has the integral as its voltage.
            self.extra.push(format!("B{node} 0 {node} I=({inside})"));
            self.extra.push(format!("C{node} {node} 0 1 ic=0"));
            self.extra.push(format!("R{node} {node} 0 1e12"));
        }
        Ok(text)
    }

    /// An expression for a behavioural source.
    pub fn source(&mut self, text: &str) -> Outcome<String> {
        let expr = expr::read(unquoted(text))?;
        // `=pwl(` at the start is a special form of ngspice.
        Ok(format!("({})", self.write(&expr, Place::Source)?))
    }

    /// A value that is known before the simulation starts.
    pub fn value(&self, text: &str) -> Outcome<String> {
        let text = unquoted(text);
        if let Some(v) = expr::printed_number(text) {
            return Ok(format!("{v:e}"));
        }
        let expr = expr::read(text)?;
        if let Some(v) = expr.constant() {
            return Ok(format!("{v:e}"));
        }
        let node = |n: &str| self.node(n);
        let branch = Self::branch;
        let mut scope = Scope {
            params: &self.params,
            functions: &self.functions,
            node: &node,
            branch: &branch,
            integrals: Vec::new(),
            prefix: String::new(),
            unknown: &self.unknown,
        };
        Ok(format!("{{{}}}", expr.write(Place::Parameter, &mut scope)?))
    }

    fn parameters(&self, text: &str) -> Outcome<Vec<String>> {
        parameters(text)
            .into_iter()
            .map(|(name, value)| {
                if name.contains('(') {
                    return self.function(&format!("{name} {{{value}}}"));
                }
                Ok(format!(
                    ".param {}={}",
                    expr::safe_name(&name),
                    self.value(&value)?
                ))
            })
            .collect()
    }

    fn function(&self, text: &str) -> Outcome<String> {
        let (head, body) = text
            .split_once(')')
            .ok_or("the function has no arguments")?;
        let (name, args) = head
            .split_once('(')
            .ok_or("the function has no arguments")?;
        let args: Vec<&str> = args
            .split(',')
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .collect();
        let body = body.trim().trim_start_matches('=').trim();
        let expr = expr::read(unquoted(body))?;
        let mut params = self.params.clone();
        params.extend(args.iter().map(|a| a.to_ascii_lowercase()));
        let node = |n: &str| self.node(n);
        let branch = Self::branch;
        let mut scope = Scope {
            params: &params,
            functions: &self.functions,
            node: &node,
            branch: &branch,
            integrals: Vec::new(),
            prefix: String::new(),
            unknown: &self.unknown,
        };
        let written = expr.write(Place::Source, &mut scope)?;
        if !scope.integrals.is_empty() {
            return Err("a function can't hold an integral".to_string());
        }
        let args: Vec<String> = args.iter().map(|a| expr::safe_name(a)).collect();
        Ok(format!(
            ".func {}({}) {{{written}}}",
            expr::safe_name(name.trim()),
            args.join(",")
        ))
    }

    fn line(&mut self, text: &str) -> Outcome<Vec<String>> {
        let word = first_word(text);
        if word.starts_with('.') {
            return match word.as_str() {
                ".param" | ".params" => self.parameters(after_word(text)),
                ".func" => self.function(after_word(text)).map(|l| vec![l]),
                ".model" => {
                    let (name, _) = model_head(text)?;
                    self.model(&name)
                }
                ".ic" | ".nodeset" => {
                    let mut out = word.clone();
                    for (name, value) in assignments(after_word(text)) {
                        let node = name
                            .trim()
                            .to_ascii_lowercase()
                            .strip_prefix("v(")
                            .map(|n| n.trim_end_matches(')').trim().to_string())
                            .ok_or(format!("`{name}` is no voltage"))?;
                        let _ = write!(out, " v({})={}", self.node(&node), self.value(&value)?);
                    }
                    Ok(vec![out])
                }
                // What to run and what to show belongs to the circuit the part came from.
                _ => Ok(Vec::new()),
            };
        }
        self.element(text)
    }

    #[allow(clippy::too_many_lines)]
    fn element(&mut self, text: &str) -> Outcome<Vec<String>> {
        let opened = open_nodes(text);
        let text = opened.as_str();
        let first = text.chars().next().unwrap_or(' ').to_ascii_lowercase();
        let mut words = if matches!(first, 'e' | 'g' | 'b' | 'u') {
            // The brackets of a table are not always closed, and the vendor dialect does not mind.
            text.split_whitespace().map(ToString::to_string).collect()
        } else {
            tokens(text)?
        };
        let name = expr::safe_name(&words[0]);
        let terminals = match first {
            'r' | 'c' | 'l' | 'v' | 'i' | 'd' | 'e' | 'g' | 'f' | 'h' | 'b' | 's' | 'w' => 2,
            'q' | 'j' | 'z' => 3,
            'm' | 't' | 'o' => 4,
            'x' | 'k' | 'u' | 'a' | 'n' => 0,
            _ => {
                return Err(format!(
                    "ngspice has no element `{}`",
                    first.to_ascii_uppercase()
                ))
            }
        };
        if words.len() <= terminals {
            return Err("it is not complete".to_string());
        }
        let mut nodes: Vec<String> = words[1..=terminals].iter().map(|n| self.node(n)).collect();
        // A current is measured by a source of zero volts in front of the terminal.
        for (at, node) in nodes.iter_mut().enumerate() {
            if self.sensed.contains(&(words[0].to_ascii_lowercase(), at)) {
                let inner = self.fresh("sense");
                let source = sense_name(&words[0], at);
                self.extra.push(format!("{source} {node} {inner} 0"));
                *node = inner;
            }
        }
        let rest: Vec<String> = words.split_off(terminals + 1);
        match first {
            'r' | 'c' | 'l' => self.passive(first, &name, &nodes, skip_words(text, 3)),
            'v' | 'i' => self.independent(first, &name, &nodes, &rest),
            'd' | 'q' | 'j' | 'm' | 'z' => self.device(first, &name, nodes, &rest),
            'e' | 'g' => self.controlled(first, &name, &nodes, text),
            'f' | 'h' => self.by_current(&name, &nodes, &rest),
            'b' => self.behavioural(&name, &nodes, text),
            's' | 'w' => self.switch(first, &name, &nodes, &rest),
            't' | 'o' => self.line_element(&name, &nodes, &rest),
            'k' => self.coupling(&name, &rest),
            'x' => self.instance(&name, text),
            _ => super::digital::element(self, text),
        }
    }

    fn passive(
        &mut self,
        first: char,
        name: &str,
        nodes: &[String],
        body: &str,
    ) -> Outcome<Vec<String>> {
        let at = first_assignment(body).unwrap_or(body.len());
        let words = tokens(&body[..at])?;
        let mut plain: Vec<&str> = words.iter().map(String::as_str).collect();
        plain.retain(|w| !w.eq_ignore_ascii_case("noiseless"));
        let set = assignments(&body[at..]);
        // `RMOD 5` or `5 RMOD`, and `[RMOD]` in some vendor libraries.
        let is_model = |w: &str| self.is_model(w);
        let model = plain
            .iter()
            .position(|w| is_model(w))
            .map(|i| plain.remove(i));
        let mut value = plain.first().map(ToString::to_string);
        let mut out = Vec::new();
        let (mut series, mut inductance, mut across, mut capacitance) = (None, None, None, None);
        let mut tail = String::new();
        let mut charge = None;
        for (n, v) in set {
            let n = n.to_ascii_lowercase();
            let v = without_noiseless(&v).to_string();
            match n.as_str() {
                "r" | "c" | "l" if n.starts_with(first) => value = Some(v),
                "value" => value = Some(v),
                "q" if first == 'c' => charge = Some(v),
                "tc" => {
                    let parts = v.split(|c: char| c == ',' || c.is_whitespace());
                    for (i, p) in parts.filter(|p| !p.is_empty()).enumerate().take(2) {
                        let _ = write!(tail, " tc{}={}", i + 1, self.value(p)?);
                    }
                }
                "tc1" | "tc2" | "ic" | "m" | "temp" | "dtemp" | "w" | "l" => {
                    let _ = write!(tail, " {n}={}", self.value(&v)?);
                }
                "rser" => series = Some(v),
                "lser" => inductance = Some(v),
                "rpar" => across = Some(v),
                "cpar" => capacitance = Some(v),
                "x" | "mfg" | "pn" | "type" | "irms" | "vrms" | "ipk" | "dcr" | "v" | "tol"
                | "noise" | "noisy" => {}
                _ => return Err(format!("`{n}` is not known for this element")),
            }
        }
        if plain.len() > 1 {
            return Err(format!("`{}` is not understood", plain[1]));
        }
        let (mut a, b) = (nodes[0].clone(), nodes[1].clone());
        if let Some(v) = across {
            out.push(format!("R{name}_par {a} {b} {}", self.value(&v)?));
        }
        if let Some(v) = capacitance {
            out.push(format!("C{name}_par {a} {b} {}", self.value(&v)?));
        }
        for (kind, v) in [('R', series), ('L', inductance)] {
            if let Some(v) = v {
                let inner = self.fresh("ser");
                out.push(format!("{kind}{name}_ser {a} {inner} {}", self.value(&v)?));
                a = inner;
            }
        }
        if let Some(charge) = charge {
            // The current is the change of a charge that depends on the voltage.
            let across = format!("V({},{})", nodes[0], nodes[1]);
            let charge = replace_word(unquoted(&charge), "x", &across);
            let charge = self.source(&charge)?;
            let (q, s) = (self.fresh("q"), self.fresh("s"));
            out.push(format!("B{name}_q {q} 0 V=1e9*{charge}"));
            out.push(format!("C{name}_q {q} {s} 1e-9"));
            out.push(format!("V{name}_q {s} 0 0"));
            out.push(format!("F{name}_q {a} {b} V{name}_q 1"));
            return Ok(out);
        }
        let mut card = None;
        let mut factor = None;
        if let Some(m) = model {
            let found = self
                .find_model(m)
                .ok_or(format!("the model `{m}` is missing"))?;
            // In the vendor dialect, `R` of a resistor model is a factor and no value.
            factor = found.value(&first.to_string()).map(ToString::to_string);
            card = Some(expr::safe_name(m));
        }
        let value = match (value, factor) {
            (Some(v), Some(f)) => format!("({})*({})", unquoted(&v), unquoted(&f)),
            (Some(v), None) | (None, Some(v)) => v,
            (None, None) => return Err("it has no value".to_string()),
        };
        let written = match self.value(&value) {
            Ok(v) => v,
            // A value that follows a voltage.
            Err(_) => format!("{first}='{}'", self.source(&value)?),
        };
        out.push(format!(
            "{name} {a} {b}{} {written}{tail}",
            card.map(|c| format!(" {c}")).unwrap_or_default()
        ));
        Ok(out)
    }

    fn independent(
        &mut self,
        first: char,
        name: &str,
        nodes: &[String],
        rest: &[String],
    ) -> Outcome<Vec<String>> {
        let mut line = String::new();
        let mut out = Vec::new();
        let mut a = nodes[0].clone();
        let mut i = 0;
        let mut steady = true;
        while i < rest.len() {
            let word = &rest[i];
            let low = word.to_ascii_lowercase();
            i += 1;
            if let Some((n, v)) = assigned(word) {
                match n.as_str() {
                    "rser" if first == 'v' => {
                        let inner = self.fresh("ser");
                        out.push(format!("R{name}_ser {a} {inner} {}", self.value(&v)?));
                        a = inner;
                    }
                    "cpar" => {
                        out.push(format!(
                            "C{name}_par {} {} {}",
                            nodes[0],
                            nodes[1],
                            self.value(&v)?
                        ));
                    }
                    "dc" => {
                        let _ = write!(line, " dc {}", self.value(&v)?);
                    }
                    "ac" => {
                        let _ = write!(line, " ac {}", self.value(&v)?);
                    }
                    _ => return Err(format!("`{n}` is not known for a source")),
                }
                continue;
            }
            if matches!(low.as_str(), "dc" | "ac") {
                line.push(' ');
                line.push_str(&low);
                if low == "ac" {
                    steady = false;
                }
                continue;
            }
            let shape = low.split('(').next().unwrap_or("").trim().to_string();
            if matches!(shape.as_str(), "tbl" | "table") {
                // A current that follows the voltage across it, as the freeware dialect draws a load.
                let mut args = vec![expr::read(&format!("V({},{})", nodes[0], nodes[1]))?];
                for v in tokens(&word[shape.len()..].replace([',', '(', ')'], " "))? {
                    args.push(expr::read(unquoted(&v))?);
                }
                let table = self.write(&Expr::Call("table".to_string(), args), Place::Source)?;
                let kind = first.to_ascii_uppercase();
                return Ok(vec![format!(
                    "B{name}_t {} {} {kind}=({table})",
                    nodes[0], nodes[1]
                )]);
            }
            if matches!(
                shape.as_str(),
                "pulse" | "sin" | "sine" | "exp" | "pwl" | "sffm" | "am"
            ) {
                steady = false;
                let mut inside = word[shape.len()..].trim().to_string();
                if inside.is_empty() {
                    if rest.get(i).is_some_and(|w| w.starts_with('(')) {
                        inside.clone_from(&rest[i]);
                        i += 1;
                    } else {
                        inside = rest[i..].join(" ");
                        i = rest.len();
                    }
                }
                let inside = inside.trim_start_matches('(').trim_end_matches(')');
                let shape = if shape == "sine" { "sin" } else { &shape };
                let mut values = Vec::new();
                for v in tokens(&inside.replace([',', '(', ')'], " ")).unwrap_or_default() {
                    values.push(
                        self.value(&v)
                            .map_err(|_| format!("`{v}` is not understood"))?,
                    );
                }
                let _ = write!(line, " {shape}({})", values.join(" "));
                continue;
            }
            let value = self.value(word)?;
            line.push(' ');
            line.push_str(&value);
        }
        if line.contains("temper") && steady {
            let value = line.trim().trim_start_matches("dc").trim();
            let value = value.trim_matches(|c| matches!(c, '{' | '}'));
            let kind = first.to_ascii_uppercase();
            if first == 'v' {
                // It stays a voltage source, so that its current can be asked for.
                let inner = self.fresh("t");
                out.push(format!("B{name}_t {inner} {} V=({value})", nodes[1]));
                out.push(format!("{name} {a} {inner} 0"));
            } else {
                out.push(format!("B{name}_t {a} {} {kind}=({value})", nodes[1]));
            }
            return Ok(out);
        }
        out.push(format!("{name} {a} {}{line}", nodes[1]));
        Ok(out)
    }

    fn device(
        &mut self,
        first: char,
        name: &str,
        mut nodes: Vec<String>,
        rest: &[String],
    ) -> Outcome<Vec<String>> {
        let mut plain: Vec<String> = Vec::new();
        let mut tail = String::new();
        for word in rest {
            match assigned(word) {
                Some((n, _)) if REMARKS.contains(&n.as_str()) => {}
                // Not the ideality of the diode, which is what ngspice would take it for.
                Some((n, v)) if first == 'd' && n == "n" => {
                    if expr::number(&v) != Some(1.0) {
                        return Err("several diodes in series are not translated".to_string());
                    }
                }
                Some((n, v)) => {
                    let _ = write!(tail, " {n}={}", self.value(&v)?);
                }
                None => plain.push(word.clone()),
            }
        }
        // The model is the last name; what stands before it are nodes.
        let at = plain.iter().position(|w| self.is_model(w)).ok_or_else(|| {
            match (first, plain.first()) {
                ('m', None) => format!("the model `{}` is missing", nodes[3]),
                (_, Some(w)) => format!("the model `{w}` is missing"),
                _ => "it has no model".to_string(),
            }
        });
        let mut out = Vec::new();
        let model = match at {
            Ok(at) => {
                nodes.extend(plain.drain(..at).map(|n| self.node(&n)).collect::<Vec<_>>());
                plain.remove(0)
            }
            // A power MOSFET of the freeware dialect may come without its body.
            Err(why) => {
                if first == 'm' && self.is_model(&nodes[3]) {
                    nodes.pop().unwrap_or_default()
                } else {
                    return Err(why);
                }
            }
        };
        let card = self
            .find_model(&model)
            .ok_or(format!("the model `{model}` is missing"))?;
        if !self.defined(&model) {
            self.extra.push(format!(".model {model} {}()", card.kind));
            self.models.insert(key(&model), card.clone());
        }
        let mut model = expr::safe_name(&model);
        for word in plain {
            if word.eq_ignore_ascii_case("off") {
                tail.push_str(" off");
            } else if first == 'q' || first == 'd' || first == 'j' || first == 'z' {
                let _ = write!(tail, " area={}", self.value(&word)?);
            } else {
                return Err(format!("`{word}` is not understood"));
            }
        }
        let most = match first {
            'd' => 2,
            'q' | 'm' => 4,
            _ => 3,
        };
        if nodes.len() > most {
            return Err("it has too many nodes".to_string());
        }
        for (from, to) in [("t_abs", "temp"), ("t_rel_global", "dtemp")] {
            if let Some(v) = card.value(from) {
                let _ = write!(tail, " {to}={}", self.value(v)?);
            }
        }
        let mut name = name.to_string();
        match card.kind.as_str() {
            "vdmos" => nodes.truncate(3),
            "sidiode" => {
                name = format!("A{name}");
                model.push_str("_a");
                tail.clear();
            }
            "nmos" | "pmos" => {
                if nodes.len() < 4 {
                    nodes.push(nodes[2].clone());
                }
                if let Some(r) = card.value("rg").filter(|r| expr::number(r) != Some(0.0)) {
                    let inner = self.fresh("gate");
                    out.push(format!("R{name}_g {} {inner} {}", nodes[1], self.value(r)?));
                    nodes[1] = inner;
                }
                if let Some(r) = card.value("rds").filter(|r| expr::number(r) != Some(0.0)) {
                    out.push(format!(
                        "R{name}_ds {} {} {}",
                        nodes[0],
                        nodes[2],
                        self.value(r)?
                    ));
                }
            }
            _ => {}
        }
        out.push(format!("{name} {} {model}{tail}", nodes.join(" ")));
        Ok(out)
    }

    /// `E` and `G`, in all the forms that the vendor dialect has.
    fn controlled(
        &mut self,
        first: char,
        name: &str,
        nodes: &[String],
        text: &str,
    ) -> Outcome<Vec<String>> {
        let output = if first == 'e' { 'V' } else { 'I' };
        let body = skip_words(text, 3);
        let low = body.to_ascii_lowercase();
        let after = |word: &str| -> Option<&str> {
            let tail = low.strip_prefix(word)?;
            tail.starts_with(|c: char| c.is_whitespace() || matches!(c, '=' | '{' | '('))
                .then(|| body[word.len()..].trim_start())
        };
        let source = |inside: &str| format!("B{name} {} {} {output}={inside}", nodes[0], nodes[1]);
        if let Some(rest) = after("value")
            .or_else(|| after("vol"))
            .or_else(|| after("cur"))
        {
            let expression = rest.trim_start_matches('=').trim();
            let (expression, trailing) = split_trailing(expression);
            let mut out = vec![source(&self.source(expression)?)];
            out.extend(self.shunts(name, nodes, &trailing)?);
            return Ok(out);
        }
        if let Some(rest) = after("table") {
            let (input, points) = braced(rest.trim_start_matches('=').trim())?;
            let points = points.trim().trim_start_matches('=').trim();
            let mut values = Vec::new();
            for word in tokens(&points.replace([',', '(', ')'], " "))? {
                values.push(expr::read(unquoted(&word))?);
            }
            let mut args = vec![expr::read(input)?];
            args.extend(values);
            let table = self.write(&Expr::Call("table".to_string(), args), Place::Source)?;
            return Ok(vec![source(&format!("({table})"))]);
        }
        if let Some(rest) = after("laplace") {
            let (input, transfer) = braced(rest.trim_start_matches('=').trim())?;
            let transfer = transfer.trim().trim_start_matches('=').trim();
            return self.transfer(name, nodes, output, input, transfer);
        }
        for word in ["freq", "chebyshev", "foster", "tbl"] {
            if after(word).is_some() {
                return Err(format!("`{}` is not translated", word.to_ascii_uppercase()));
            }
        }
        if after("poly").is_some() {
            let (count, tail) = body[4..]
                .trim_start()
                .strip_prefix('(')
                .and_then(|r| r.split_once(')'))
                .ok_or("`POLY` without a number of inputs")?;
            let count: usize = count
                .trim()
                .parse()
                .map_err(|_| "`POLY` without a number of inputs")?;
            let words = tokens(&tail.replace([',', '(', ')'], " "))?;
            if words.len() <= 2 * count {
                return Err("it is not complete".to_string());
            }
            let mut line = format!("{name} {} {} POLY({count})", nodes[0], nodes[1]);
            for word in &words[..2 * count] {
                line.push(' ');
                line.push_str(&self.node(word));
            }
            for word in &words[2 * count..] {
                line.push(' ');
                line.push_str(&self.value(word)?);
            }
            return Ok(vec![line]);
        }
        let words = tokens(&spread(body))?;
        if words.len() < 3 {
            if let [only] = words.as_slice() {
                if only.starts_with(['{', '\'']) {
                    return Ok(vec![source(&self.source(only)?)]);
                }
            }
            return Err("it is not complete".to_string());
        }
        let (plus, minus) = (self.node(&words[0]), self.node(&words[1]));
        if let Some((n, v)) = assigned(&words[2]) {
            if n == "laplace" {
                let input = format!("V({plus},{minus})");
                return self.transfer(name, nodes, output, &input, &v);
            }
            if matches!(n.as_str(), "table" | "tbl") {
                let inside = v.trim_start_matches('(').trim_end_matches(')').to_string();
                let table = format!("table(V({plus},{minus}),{inside})");
                return Ok(vec![source(&self.source(&table)?)]);
            }
            if n != "gain" {
                return Err(format!("`{n}` is not known for a controlled source"));
            }
        }
        if words.len() > 3 {
            // Several values without a word are a polynomial of one input, as in SPICE2.
            let mut line = format!("{name} {} {} POLY(1) {plus} {minus}", nodes[0], nodes[1]);
            for word in &words[2..] {
                line.push(' ');
                line.push_str(&self.value(word)?);
            }
            return Ok(vec![line]);
        }
        let gain = assigned(&words[2]).map_or_else(|| words[2].clone(), |(_, v)| v);
        Ok(vec![if let Ok(gain) = self.value(&gain) {
            format!("{name} {} {} {plus} {minus} {gain}", nodes[0], nodes[1])
        } else {
            {
                let gain = self.source(&gain)?;
                source(&format!("{gain}*v({plus},{minus})"))
            }
        }])
    }

    fn transfer(
        &mut self,
        name: &str,
        nodes: &[String],
        output: char,
        input: &str,
        transfer: &str,
    ) -> Outcome<Vec<String>> {
        let input = self.source(input)?;
        let expr = expr::read(unquoted(transfer))?;
        let transfer = {
            let node = |n: &str| self.node(n);
            let branch = Self::branch;
            let mut scope = Scope {
                params: &self.params,
                functions: &self.functions,
                node: &node,
                branch: &branch,
                integrals: Vec::new(),
                prefix: String::new(),
                unknown: &self.unknown,
            };
            laplace::transfer(&expr, &mut scope)?
        };
        let list = |values: &[String]| -> String {
            let braced: Vec<String> = values.iter().map(|v| format!("{{{v}}}")).collect();
            braced.join(" ")
        };
        if transfer.below.len() < 2 {
            let gain = format!("({{{}}}/{{{}}})", transfer.above[0], transfer.below[0]);
            return Ok(vec![format!(
                "B{name} {} {} {output}={gain}*{input}",
                nodes[0], nodes[1]
            )]);
        }
        let (from, to, model) = (self.fresh("in"), self.fresh("out"), self.fresh("sx"));
        let start = vec!["0"; transfer.below.len() - 1].join(" ");
        let last = if output == 'V' { 'E' } else { 'G' };
        Ok(vec![
            format!("B{name}_in {from} 0 V={input}"),
            format!("A{name}_h {from} {to} {model}"),
            format!(
                ".model {model} s_xfer(gain=1 num_coeff=[{}] den_coeff=[{}] int_ic=[{start}])",
                list(&transfer.above),
                list(&transfer.below)
            ),
            format!("{last}{name}_out {} {} {to} 0 1", nodes[0], nodes[1]),
        ])
    }

    fn by_current(
        &mut self,
        name: &str,
        nodes: &[String],
        rest: &[String],
    ) -> Outcome<Vec<String>> {
        let line = rest.join(" ");
        let low = line.to_ascii_lowercase();
        let head = format!("{name} {} {}", nodes[0], nodes[1]);
        if low.starts_with("poly") {
            let (count, tail) = line[4..]
                .trim_start()
                .strip_prefix('(')
                .and_then(|r| r.split_once(')'))
                .ok_or("`POLY` without a number of inputs")?;
            let count: usize = count
                .trim()
                .parse()
                .map_err(|_| "`POLY` without a number of inputs")?;
            let words = tokens(&tail.replace([',', '(', ')'], " "))?;
            if words.len() <= count {
                return Err("it is not complete".to_string());
            }
            let mut out = format!("{head} POLY({count})");
            for word in &words[..count] {
                out.push(' ');
                out.push_str(&Self::branch("i", word));
            }
            for word in &words[count..] {
                out.push(' ');
                out.push_str(&self.value(word)?);
            }
            return Ok(vec![out]);
        }
        match rest {
            [source, gain] => Ok(vec![format!(
                "{head} {} {}",
                Self::branch("i", source),
                self.value(gain)?
            )]),
            // `F1 a b VALUE={...}`: some libraries have it, and it means the same as for `G`.
            _ if low.starts_with("value") => {
                let output = if name.starts_with(['f', 'F']) {
                    'I'
                } else {
                    'V'
                };
                let expression = line[5..].trim_start().trim_start_matches('=');
                let expression = self.source(expression)?;
                Ok(vec![format!(
                    "B{name} {} {} {output}={expression}",
                    nodes[0], nodes[1]
                )])
            }
            _ => Err("it is not complete".to_string()),
        }
    }

    fn behavioural(&mut self, name: &str, nodes: &[String], text: &str) -> Outcome<Vec<String>> {
        let body = skip_words(text, 3);
        let (kind, rest) = body
            .split_once('=')
            .ok_or("a GaAs transistor is not translated")?;
        let kind = kind.trim().to_ascii_uppercase();
        if !matches!(kind.as_str(), "V" | "I" | "R") {
            return Err(format!("`{kind}` is not known for a behavioural source"));
        }
        let (expression, trailing) = split_trailing(rest);
        if let Some((_, h)) = trailing.iter().find(|(n, _)| n == "laplace") {
            let mut out = self.transfer(
                name,
                nodes,
                kind.chars().next().unwrap_or('V'),
                expression,
                h,
            )?;
            out.extend(self.shunts(name, nodes, &trailing)?);
            return Ok(out);
        }
        let expression = self.source(expression)?;
        if kind == "R" {
            return Ok(vec![format!(
                "R{name} {} {} r='{expression}'",
                nodes[0], nodes[1]
            )]);
        }
        let mut out = Vec::new();
        let mut a = nodes[0].clone();
        if let Some((_, r)) = trailing.iter().find(|(n, _)| n == "rser") {
            let inner = self.fresh("ser");
            out.push(format!("R{name}_ser {a} {inner} {}", self.value(r)?));
            a = inner;
        }
        out.push(format!("{name} {a} {} {kind}={expression}", nodes[1]));
        out.extend(self.shunts(name, nodes, &trailing)?);
        Ok(out)
    }

    /// `Rpar` and `Cpar`, which the freeware dialect has on most elements.
    fn shunts(
        &self,
        name: &str,
        nodes: &[String],
        trailing: &[(String, String)],
    ) -> Outcome<Vec<String>> {
        let mut out = Vec::new();
        for (n, v) in trailing {
            let kind = match n.as_str() {
                "rpar" => 'R',
                "cpar" => 'C',
                _ => continue,
            };
            out.push(format!(
                "{kind}{name}_par {} {} {}",
                nodes[0],
                nodes[1],
                self.value(v)?
            ));
        }
        Ok(out)
    }

    fn switch(
        &mut self,
        first: char,
        name: &str,
        nodes: &[String],
        rest: &[String],
    ) -> Outcome<Vec<String>> {
        let words = tokens(&spread(&rest.join(" ")))?;
        let controls = if first == 's' { 2 } else { 1 };
        let model = words.get(controls).ok_or("it is not complete")?;
        let card = self
            .find_model(model)
            .ok_or(format!("the model `{model}` is missing"))?;
        let control = if first == 's' {
            format!("{} {}", self.node(&words[0]), self.node(&words[1]))
        } else {
            Self::branch("i", &words[0])
        };
        let model = expr::safe_name(model);
        if matches!(card.kind.as_str(), "pswitch" | "aswitch") {
            let kind = if first == 's' { "gd" } else { "vnam" };
            return Ok(vec![format!(
                "A{name} %{kind}({control}) %gd({} {}) {model}",
                nodes[0], nodes[1]
            )]);
        }
        let mut line = format!("{name} {} {} {control} {model}", nodes[0], nodes[1]);
        for word in &words[controls + 1..] {
            if !matches!(word.to_ascii_lowercase().as_str(), "on" | "off") {
                return Err(format!("`{word}` is not understood"));
            }
            line.push(' ');
            line.push_str(word);
        }
        Ok(vec![line])
    }

    fn line_element(
        &mut self,
        name: &str,
        nodes: &[String],
        rest: &[String],
    ) -> Outcome<Vec<String>> {
        let mut set: BTreeMap<String, String> = BTreeMap::new();
        let mut model = None;
        for word in rest {
            match assigned(word) {
                Some((n, v)) => {
                    set.insert(n, v);
                }
                None if model.is_none() => model = Some(word.clone()),
                None => return Err(format!("`{word}` is not understood")),
            }
        }
        if let Some(card) = model.as_deref().and_then(|m| self.find_model(m)) {
            if card.kind == "ltra" && set.is_empty() {
                let model = expr::safe_name(&model.unwrap_or_default());
                return Ok(vec![format!("O{name} {} {model}", nodes.join(" "))]);
            }
            for (n, v) in card.values {
                set.entry(n).or_insert(v);
            }
        } else if let Some(m) = model {
            return Err(format!("the model `{m}` is missing"));
        }
        if ["r", "g", "len"].iter().any(|n| set.contains_key(*n)) {
            let m = self.fresh("line");
            let mut line = format!(".model {m} ltra(");
            for n in ["r", "l", "g", "c", "len"] {
                let v = set.get(n).map_or(Ok("0".to_string()), |v| self.value(v))?;
                let _ = write!(line, " {n}={v}");
            }
            line.push_str(" compactrel=1e-3 compactabs=1e-14)");
            return Ok(vec![line, format!("O{name} {} {m}", nodes.join(" "))]);
        }
        let mut line = format!("{name} {}", nodes.join(" "));
        for (n, v) in &set {
            let n = if n == "zo" { "z0" } else { n };
            if !matches!(n, "z0" | "td" | "f" | "nl") {
                return Err(format!("`{n}` is not known for a line"));
            }
            let _ = write!(line, " {n}={}", self.value(v)?);
        }
        Ok(vec![line])
    }

    fn coupling(&mut self, name: &str, rest: &[String]) -> Outcome<Vec<String>> {
        let coils: Vec<&String> = rest
            .iter()
            .take_while(|w| w.starts_with(['l', 'L']))
            .filter(|w| !self.params.contains(&w.to_ascii_lowercase()))
            .collect();
        let factor = rest.get(coils.len()).ok_or("it has no coupling factor")?;
        if rest.len() > coils.len() + 1 {
            return Err("a magnetic core is not translated".to_string());
        }
        if coils.len() < 2 {
            return Err("it couples fewer than two coils".to_string());
        }
        let factor = self.value(assigned(factor).map_or(factor.as_str(), |_| {
            factor.split_once('=').map_or("", |(_, v)| v)
        }))?;
        let mut out = Vec::new();
        for (i, a) in coils.iter().enumerate() {
            for b in &coils[i + 1..] {
                let n = if coils.len() == 2 {
                    String::new()
                } else {
                    format!("_{}", out.len())
                };
                out.push(format!(
                    "{name}{n} {} {} {factor}",
                    expr::safe_name(a),
                    expr::safe_name(b)
                ));
            }
        }
        Ok(out)
    }

    fn instance(&mut self, name: &str, text: &str) -> Outcome<Vec<String>> {
        let header = Header::read(text)?;
        // The words are read as if it were a head: the first is a node and the last the name.
        let mut words = vec![header.name];
        words.extend(header.pins);
        let part = words.pop().ok_or("it is not complete")?;
        let mut nodes: Vec<String> = words.iter().map(|n| self.node(n)).collect();
        let mut called = crate::sanitize_node_name(&part);
        if let Some(d) = self.library.find(Kind::Subcircuit, &part) {
            let inner = Header::read(&d.lines[0].text)?;
            let least = inner.pins.len();
            let most = least + inner.optional.len();
            if nodes.len() < least || nodes.len() > most {
                return Err(format!("`{part}` has {least} pins, not {}", nodes.len()));
            }
            for (_, node) in &inner.optional[nodes.len() - least..] {
                nodes.push(self.node(node));
            }
            if most > least {
                called.push_str(WITH_ALL_PINS);
            }
        }
        let mut line = format!("{name} {} {called}", nodes.join(" "));
        for (n, v) in &header.params {
            let _ = write!(line, " {}={}", expr::safe_name(n), self.value(v)?);
        }
        Ok(vec![line])
    }

    fn is_model(&self, name: &str) -> bool {
        let name = name.trim_matches(|c| matches!(c, '[' | ']'));
        self.defined(name) || is_default(name)
    }

    fn defined(&self, name: &str) -> bool {
        self.models.contains_key(&key(name)) || self.library.find(Kind::Model, name).is_some()
    }

    pub fn find_model(&self, name: &str) -> Option<Card> {
        let name = name.trim_matches(|c| matches!(c, '[' | ']'));
        let given = self.models.get(&key(name)).cloned().or_else(|| {
            let d = self.library.find(Kind::Model, name)?;
            self.card(&d.lines[0].text, 0).ok().map(|(_, c)| c)
        });
        let mut card = match given {
            Some(card) => card,
            None if is_default(name) => Card {
                kind: name.to_ascii_lowercase(),
                values: Vec::new(),
                flags: Vec::new(),
            },
            None => return None,
        };
        adapt(&mut card);
        Some(card)
    }

    /// Read a model, with what it takes over from another one.
    fn card(&self, text: &str, depth: usize) -> Outcome<(String, Card)> {
        let (name, rest) = model_head(text)?;
        if depth > 8 {
            return Err("the model is based on itself".to_string());
        }
        let mut rest = rest;
        let mut values = Vec::new();
        let mut flags = Vec::new();
        let mut kind = None;
        if rest
            .get(..4)
            .is_some_and(|w| w.eq_ignore_ascii_case("ako:"))
        {
            let base = rest[4..]
                .split(|c: char| c.is_whitespace() || c == '(')
                .find(|w| !w.is_empty())
                .unwrap_or("")
                .to_string();
            let base = base.as_str();
            rest = rest[4..].trim_start()[base.len()..]
                .trim_start()
                .to_string();
            let card = if let Some(card) = self.models.get(&key(base)) {
                card.clone()
            } else {
                let d = self
                    .library
                    .find(Kind::Model, base)
                    .ok_or(format!("the model `{base}` is missing"))?;
                self.card(&d.lines[0].text, depth + 1)?.1
            };
            kind = Some(card.kind);
            values = card.values;
            flags = card.flags;
        }
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '(' | '='))
            .unwrap_or(rest.len());
        let word = rest[..end].to_ascii_lowercase();
        if !word.is_empty() && !rest[end..].trim_start().starts_with('=') {
            kind = Some(word);
            rest = rest[end..].to_string();
        }
        let inside = rest.trim();
        let inside = inside
            .strip_prefix('(')
            .map_or(inside, |i| i.strip_suffix(')').unwrap_or(i));
        let inside = apart(inside);
        for word in tokens(&inside)? {
            match assigned(&word) {
                Some((n, v)) => values.push((n, v)),
                // `LOT/GAUSS 5%` and `DEV 5%` are for Monte Carlo runs of the vendor dialect.
                None if word.ends_with('%') || word.starts_with([')', '(']) => {}
                None => flags.push(word.to_ascii_lowercase()),
            }
        }
        Ok((
            name,
            Card {
                kind: kind.ok_or("the model has no kind")?,
                values,
                flags,
            },
        ))
    }

    /// Lines of a model for ngspice.
    fn model(&self, name: &str) -> Outcome<Vec<String>> {
        // Read it again, so that what is wrong with it shows.
        let line = self
            .library
            .find(Kind::Model, name)
            .map(|d| d.lines[0].text.clone());
        let mut card = match (self.models.get(&key(name)), line) {
            (Some(card), _) => card.clone(),
            (None, Some(line)) => self.card(&line, 0)?.1,
            (None, None) => return Err("the model is not understood".to_string()),
        };
        adapt(&mut card);
        let kind = card.kind.clone();
        let mut safe = expr::safe_name(name);
        match kind.as_str() {
            // These are read where they are used.
            "ugate" | "utgate" | "ueff" | "ugff" | "udly" | "uio" | "uadc" | "udac" | "uwdth"
            | "usuhd" | "urom" | "uram" | "dinput" | "doutput" | "trn" | "ltra"
                if kind != "ltra" =>
            {
                return Ok(Vec::new())
            }
            "core" | "nigbt" | "gasfet" => {
                return Err(format!(
                    "ngspice has no model of the kind `{}`",
                    kind.to_ascii_uppercase()
                ))
            }
            "sidiode" => safe.push_str("_a"),
            _ => {}
        }
        let mut line = format!(".model {safe} {kind}(");
        let factor = match kind.as_str() {
            "r" | "c" | "l" => kind.as_str(),
            _ => "",
        };
        for flag in &card.flags {
            if matches!(flag.as_str(), "pchan" | "nchan") {
                line.push(' ');
                line.push_str(flag);
            }
        }
        let level = card.value("level").and_then(expr::number).unwrap_or(1.0);
        for (n, v) in &card.values {
            let gone = n == factor
                || (REMARKS.contains(&n.as_str()) && !(n == "ron" && kind != "vdmos"))
                || matches!(n.as_str(), "t_abs" | "t_rel_global" | "t_rel_local")
                || (matches!(kind.as_str(), "nmos" | "pmos") && matches!(n.as_str(), "rg" | "rds"));
            if unmodelled(&kind, level, n) {
                self.ignored.borrow_mut().insert(n.clone());
                continue;
            }
            if gone {
                continue;
            }
            if matches!(n.as_str(), "log" | "limit" | "version") {
                let _ = write!(line, " {n}={v}");
                continue;
            }
            let n = if n == "t_measured" { "tnom" } else { n };
            let value = self.value(v).map_err(|why| format!("{n}: {why}"))?;
            let _ = write!(line, " {n}={value}");
        }
        line.push(')');
        Ok(vec![line])
    }
}

/// Names that the freeware dialect takes for a plain model of their kind, if nothing else has them.
fn is_default(name: &str) -> bool {
    ["d", "npn", "pnp", "nmos", "pmos", "njf", "pjf"]
        .iter()
        .any(|n| name.eq_ignore_ascii_case(n))
}

fn unmodelled(kind: &str, level: f64, name: &str) -> bool {
    let kind = match kind {
        "pnp" => "npn",
        "pjf" => "njf",
        "pmos" => "nmos",
        other => other,
    };
    UNMODELLED
        .iter()
        .any(|(k, names)| *k == kind && names.contains(&name))
        // The later levels have parameters of these names.
        && !(kind == "nmos" && level > 3.0)
}

/// The kind of a model, such as `npn`.
pub(super) fn kind_of(library: &Library, name: &str) -> Option<String> {
    let part = Part::of(library, None);
    part.find_model(name).map(|card| card.kind)
}

fn is_level(level: Option<f64>, n: f64) -> bool {
    level.is_some_and(|v| (v - n).abs() < 0.5)
}

/// Kinds and levels of models that ngspice counts another way.
fn adapt(card: &mut Card) {
    let level = card.value("level").and_then(expr::number);
    let set = |card: &mut Card, name: &str, value: &str| {
        card.values.retain(|(n, _)| n != name);
        card.values.push((name.to_string(), value.to_string()));
    };
    let rename = |card: &mut Card, pairs: &[(&str, &str)]| {
        for (n, _) in &mut card.values {
            if let Some((_, to)) = pairs.iter().find(|(from, _)| from == n) {
                *n = (*to).to_string();
            }
        }
    };
    match card.kind.as_str() {
        "res" => card.kind = "r".to_string(),
        "cap" => card.kind = "c".to_string(),
        "ind" => card.kind = "l".to_string(),
        "lpnp" => {
            card.kind = "pnp".to_string();
            set(card, "subs", "-1");
        }
        "nmos" | "pmos" => {
            let thin = card.has("toxe") || card.has("toxp");
            if is_level(level, 8.0) && thin {
                set(card, "level", "14");
                set(card, "version", "4.5.0");
            } else if is_level(level, 6.0) || is_level(level, 7.0) {
                set(card, "level", "8");
                set(card, "version", "3.2.4");
            }
        }
        "d" => {
            let simple = [
                "ron",
                "roff",
                "vfwd",
                "vrev",
                "rrev",
                "ilimit",
                "revilimit",
                "epsilon",
            ];
            if simple.iter().any(|n| card.has(n)) {
                card.kind = "sidiode".to_string();
                card.flags.clear();
                card.values
                    .retain(|(n, _)| simple.contains(&n.as_str()) || n == "revepsilon");
                // Without these, ngspice takes 1 ohm for an open diode.
                for (n, v) in [("ron", "1e-3"), ("roff", "1e12")] {
                    if !card.has(n) {
                        set(card, n, v);
                    }
                }
            }
        }
        "vswitch" | "sw" => {
            let von = card.has("von") || card.has("voff");
            let smooth = card
                .value("vh")
                .and_then(expr::number)
                .filter(|vh| *vh < 0.0)
                .map(f64::abs);
            if card.kind == "vswitch" && (von || !(card.has("vt") || card.has("vh"))) {
                switch_range(card, "1", "0", "1e6");
                rename(card, &[("von", "cntl_on"), ("voff", "cntl_off")]);
                finish_switch(card, "pswitch");
            } else if let Some(vh) = smooth {
                // A negative hysteresis stands for a gradual change in the freeware dialect.
                let vt = card.value("vt").and_then(expr::number).unwrap_or(0.0);
                card.values.retain(|(n, _)| n != "vt" && n != "vh");
                set(card, "cntl_on", &format!("{:e}", vt + vh));
                set(card, "cntl_off", &format!("{:e}", vt - vh));
                switch_range(card, "1", "0", "1e12");
                finish_switch(card, "pswitch");
            } else {
                card.kind = "sw".to_string();
                card.values
                    .retain(|(n, _)| matches!(n.as_str(), "ron" | "roff" | "vt" | "vh"));
            }
        }
        "iswitch" | "csw" => {
            if card.has("ion") || card.has("ioff") {
                rename(card, &[("ion", "von"), ("ioff", "voff")]);
                switch_range(card, "1e-3", "0", "1e6");
                rename(card, &[("von", "cntl_on"), ("voff", "cntl_off")]);
                finish_switch(card, "aswitch");
                set(card, "limit", "TRUE");
            } else {
                card.kind = "csw".to_string();
            }
        }
        _ => {}
    }
}

fn switch_range(card: &mut Card, on: &str, off: &str, open: &str) {
    for (names, value) in [
        (["von", "cntl_on"], on),
        (["voff", "cntl_off"], off),
        (["ron", "r_on"], "1"),
        (["roff", "r_off"], open),
    ] {
        if !names.iter().any(|n| card.has(n)) {
            card.values.push((names[0].to_string(), value.to_string()));
        }
    }
}

fn finish_switch(card: &mut Card, kind: &str) {
    for (n, _) in &mut card.values {
        match n.as_str() {
            "ron" => *n = "r_on".to_string(),
            "roff" => *n = "r_off".to_string(),
            _ => {}
        }
    }
    card.values
        .retain(|(n, _)| matches!(n.as_str(), "r_on" | "r_off" | "cntl_on" | "cntl_off"));
    card.values.push(("log".to_string(), "TRUE".to_string()));
    card.kind = kind.to_string();
}

fn sense_name(element: &str, at: usize) -> String {
    format!(
        "Vpb_i{at}_{}",
        expr::safe_name(&element.to_ascii_lowercase())
    )
}

/// Currents that a line asks for, as `I(R1)`.
fn currents_in(text: &str) -> Vec<(String, String)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    for (i, c) in chars.iter().enumerate() {
        if *c != '(' {
            continue;
        }
        let mut from = i;
        while from > 0 && (chars[from - 1].is_alphanumeric() || chars[from - 1] == '_') {
            from -= 1;
        }
        let word: String = chars[from..i]
            .iter()
            .collect::<String>()
            .to_ascii_lowercase();
        if matches!(word.as_str(), "i" | "ic" | "ib" | "ie" | "id" | "ig" | "is") {
            let inside: String = chars[i + 1..].iter().take_while(|c| **c != ')').collect();
            out.push((word, inside.trim().to_string()));
        }
    }
    out
}

/// Sources that control an `F`, `H` or `W`.
fn controlling(text: &str) -> Vec<String> {
    let body = skip_words(text, 3);
    if body.to_ascii_lowercase().starts_with("value") {
        return Vec::new();
    }
    if !body.to_ascii_lowercase().starts_with("poly") {
        return body
            .split_whitespace()
            .take(1)
            .map(ToString::to_string)
            .collect();
    }
    let Some((count, tail)) = body[4..]
        .trim_start()
        .strip_prefix('(')
        .and_then(|r| r.split_once(')'))
    else {
        return Vec::new();
    };
    tail.replace([',', '(', ')'], " ")
        .split_whitespace()
        .take(count.trim().parse().unwrap_or(0))
        .map(ToString::to_string)
        .collect()
}

fn model_head(text: &str) -> Outcome<(String, String)> {
    let rest = after_word(text);
    let end = rest
        .find(char::is_whitespace)
        .ok_or("the model has no kind")?;
    Ok((rest[..end].to_string(), rest[end..].trim().to_string()))
}

/// Text without the braces or quotes around it.
pub(super) fn unquoted(text: &str) -> &str {
    let text = text.trim();
    for quote in ['\'', '"'] {
        if let Some(inside) = text.strip_prefix(quote).and_then(|t| t.strip_suffix(quote)) {
            return inside.trim();
        }
    }
    if let Some(inside) = text.strip_prefix('{').and_then(|t| t.strip_suffix('}')) {
        // `{a}+{b}` begins and ends with a brace too.
        let mut depth = 0_i32;
        for c in inside.chars() {
            depth += i32::from(c == '{') - i32::from(c == '}');
            if depth < 0 {
                return text;
            }
        }
        return unquoted(inside);
    }
    text
}

/// Part in braces at the start, and what follows it.
fn braced(text: &str) -> Outcome<(&str, &str)> {
    if !text.starts_with(['{', '(']) {
        let end = text.find([' ', '=']).ok_or("it is not complete")?;
        return Ok((&text[..end], &text[end..]));
    }
    let mut depth = 0_i32;
    for (i, c) in text.char_indices() {
        depth += i32::from(matches!(c, '{' | '(')) - i32::from(matches!(c, '}' | ')'));
        if depth == 0 {
            return Ok((&text[1..i], &text[i + 1..]));
        }
    }
    Err("a bracket is not closed".to_string())
}

/// Nodes in brackets, `(a,b)`, as single words.
fn spread(text: &str) -> String {
    let mut depth = 0_i32;
    text.chars()
        .map(|c| {
            depth += i32::from(c == '{') - i32::from(c == '}');
            let outside = depth == 0 && c != '}';
            if outside && matches!(c, ',') {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .map(|w| {
            let bare = w.starts_with('(') || (w.ends_with(')') && !w.contains('('));
            if bare {
                w.trim_matches(|c| matches!(c, '(' | ')'))
            } else {
                w
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn skip_words(text: &str, count: usize) -> &str {
    let mut rest = text.trim_start();
    for _ in 0..count {
        rest = rest
            .find(char::is_whitespace)
            .map_or("", |i| rest[i..].trim_start());
    }
    rest
}

fn replace_word(text: &str, word: &str, by: &str) -> String {
    let mut out = String::new();
    let mut now = String::new();
    for c in text.chars().chain(std::iter::once(' ')) {
        if c.is_alphanumeric() || c == '_' {
            now.push(c);
            continue;
        }
        if now.eq_ignore_ascii_case(word) {
            out.push_str(by);
        } else {
            out.push_str(&now);
        }
        now.clear();
        out.push(c);
    }
    out
}

/// Words of a line. Brackets, braces and quotes hold together, and so does `a = b`.
pub(super) fn tokens(text: &str) -> Outcome<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let mut now = String::new();
    let mut open: Vec<char> = Vec::new();
    let mut joins = false;
    for c in text.chars() {
        if let Some('\'' | '"') = open.last() {
            now.push(c);
            if open.last() == Some(&c) {
                open.pop();
            }
            continue;
        }
        match c {
            '\'' | '"' => open.push(c),
            '(' => open.push(')'),
            '{' => open.push('}'),
            ')' | '}' => {
                if open.last() == Some(&c) {
                    open.pop();
                } else if c == '}' {
                    return Err("`}` without `{`".to_string());
                }
            }
            _ => {}
        }
        if c == '=' && open.is_empty() {
            if now.is_empty() {
                now = out.pop().ok_or("`=` without a name")?;
            }
            now.push('=');
            joins = true;
            continue;
        }
        if open.is_empty() && (c.is_whitespace() || c == ',') {
            // `TC=1,2` is one word; a blank after `=` or `,` belongs to it.
            if joins && c == ',' {
                now.push(',');
                continue;
            }
            if joins && now.ends_with(['=', ',']) {
                continue;
            }
            if !now.is_empty() {
                out.push(std::mem::take(&mut now));
            }
            joins = false;
            continue;
        }
        // `VALUE{...}` and `)(` are apart.
        now.push(c);
    }
    if !open.is_empty() {
        return Err("a bracket is not closed".to_string());
    }
    if !now.is_empty() {
        out.push(now.trim_end_matches(',').to_string());
    }
    Ok(out)
}

/// `name=value`, the name in lower case.
pub(super) fn assigned(word: &str) -> Option<(String, String)> {
    let (name, value) = word.split_once('=')?;
    let name = name.trim().to_ascii_lowercase();
    (!name.is_empty() && !name.contains(['{', '(', '\''])).then(|| (name, value.trim().to_string()))
}

/// Where the first `name =` outside of brackets begins.
fn first_assignment(text: &str) -> Option<usize> {
    names_assigned(text).first().map(|(from, _, _)| *from)
}

/// Places of `name =` outside of brackets: start and end of the name, and start of the value.
fn names_assigned(text: &str) -> Vec<(usize, usize, usize)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0_i32;
    let mut quoted = false;
    for (i, b) in bytes.iter().enumerate() {
        match b {
            b'\'' | b'"' => quoted = !quoted,
            b'(' | b'{' if !quoted => depth += 1,
            b')' | b'}' if !quoted => depth -= 1,
            b'=' if !quoted && depth == 0 => {
                let next = bytes.get(i + 1);
                let last = i.checked_sub(1).map(|p| bytes[p]);
                if next == Some(&b'=') || matches!(last, Some(b'=' | b'<' | b'>' | b'!')) {
                    continue;
                }
                let end = text[..i].trim_end().len();
                let mut from = end;
                // `f(x, y) = ...` defines a function.
                if text[..end].ends_with(')') {
                    from = text[..end].rfind('(').unwrap_or(end);
                }
                while from > 0 {
                    let c = bytes[from - 1];
                    if c.is_ascii_whitespace() || matches!(c, b',' | b'=' | b')' | b'}') {
                        break;
                    }
                    from -= 1;
                }
                if from < end {
                    out.push((from, end, i + 1));
                }
            }
            _ => {}
        }
    }
    out
}

/// The parameters of a `.param` line. Some libraries write `.PARAM NAME 1` for one.
pub(super) fn parameters(text: &str) -> Vec<(String, String)> {
    let found = assignments(text);
    let words: Vec<&str> = text.split_whitespace().collect();
    match (found.is_empty(), words.as_slice()) {
        (true, [name, value]) => vec![((*name).to_string(), (*value).to_string())],
        _ => found,
    }
}

/// `a=1 b = {2*a}, c='3'` as pairs.
pub(super) fn assignments(text: &str) -> Vec<(String, String)> {
    let found = names_assigned(text);
    found
        .iter()
        .enumerate()
        .map(|(i, (from, end, value))| {
            let upto = found.get(i + 1).map_or(text.len(), |next| next.0);
            let value = text[*value..upto].trim().trim_end_matches(',').trim();
            (text[*from..*end].to_string(), value.to_string())
        })
        .collect()
}

/// An expression, and the attributes that the freeware dialect lets follow it.
fn split_trailing(text: &str) -> (&str, Vec<(String, String)>) {
    let found = names_assigned(text);
    let first = found
        .iter()
        .find(|(from, end, _)| TRAILING.contains(&text[*from..*end].to_ascii_lowercase().as_str()));
    let cut = first.map_or(text.len(), |(from, _, _)| *from);
    let pairs = assignments(&text[cut..])
        .into_iter()
        .map(|(n, v)| (n.to_ascii_lowercase(), v))
        .collect();
    (without_noiseless(&text[..cut]), pairs)
}

/// Parameters as `{A=1 B=2}`, the way of `IsSpice`, without the braces around them.
fn without_outer_braces(text: &str) -> String {
    let mut from = 0;
    while let Some(at) = text[from..].find('{').map(|i| i + from) {
        let Ok((inside, rest)) = braced(&text[at..]) else {
            break;
        };
        if first_assignment(inside).is_some() {
            return format!("{} {inside} {rest}", &text[..at]);
        }
        from = text.len() - rest.len();
    }
    text.to_string()
}

/// `E1 (1,2) (3,4) 5` without the brackets around its nodes.
fn open_nodes(text: &str) -> String {
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    let (mut out, mut rest) = (text[..end].to_string(), text[end..].trim_start());
    while let Some((nodes, tail)) = rest.strip_prefix('(').and_then(|r| r.split_once(')')) {
        out.push(' ');
        out.push_str(&nodes.replace(',', " "));
        rest = tail.trim_start();
    }
    out.push(' ');
    out.push_str(rest);
    out
}

fn without_noiseless(text: &str) -> &str {
    let text = text.trim();
    match text.len().checked_sub("noiseless".len()) {
        Some(at) if text.is_char_boundary(at) && text[at..].eq_ignore_ascii_case("noiseless") => {
            text[..at].trim()
        }
        _ => text,
    }
}

/// Commas outside of brackets as blanks.
fn apart(text: &str) -> String {
    let mut depth = 0_i32;
    text.chars()
        .map(|c| {
            depth += i32::from(matches!(c, '(' | '{')) - i32::from(matches!(c, ')' | '}'));
            if c == ',' && depth <= 0 {
                ' '
            } else {
                c
            }
        })
        .collect()
}
