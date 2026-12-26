//! Expressions of vendor and freeware libraries, rewritten so that ngspice gives the same value.
//!
//! ngspice knows most of the function names, but some of them mean something else: `LIMIT(8, 0, 6)`
//! is 8 there, `PWR(-2, 2)` is -4, a table goes on past its last point, and `(-2)**3` is 8 inside a
//! parameter. None of these gives an error. So each expression is read and written anew.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt::Write as _;

/// Functions that mean the same everywhere.
const SAME: &[&str] = &[
    "abs", "acos", "acosh", "asin", "asinh", "atan", "atanh", "cos", "cosh", "exp", "floor",
    "ceil", "ln", "log", "log10", "max", "min", "sgn", "sin", "sinh", "sqrt", "tan", "tanh", "ddt",
];

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Number(f64),
    Name(String),
    /// `V(a)`, `V(a, b)`, `I(source)`, `IC(transistor)`: the names in it are no expressions.
    Probe(String, Vec<String>),
    Call(String, Vec<Expr>),
    Negative(Box<Expr>),
    Not(Box<Expr>),
    Binary(Op, Box<Expr>, Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Or,
    Xor,
    And,
    Equal,
    Unequal,
    Less,
    LessEqual,
    More,
    MoreEqual,
    Plus,
    Minus,
    Times,
    Over,
    Rest,
    Power,
    /// `^`, which is a power in some libraries and an exclusive or in others.
    Hat,
}

impl Op {
    const fn binds(self) -> u8 {
        match self {
            Self::Or => 1,
            Self::Xor | Self::Hat => 2,
            Self::And => 3,
            Self::Equal | Self::Unequal => 4,
            Self::Less | Self::LessEqual | Self::More | Self::MoreEqual => 5,
            Self::Plus | Self::Minus => 6,
            Self::Times | Self::Over | Self::Rest => 7,
            Self::Power => 9,
        }
    }

    const fn sign(self) -> &'static str {
        match self {
            Self::Or => "||",
            Self::Xor | Self::Unequal | Self::Hat => "!=",
            Self::And => "&&",
            Self::Equal => "==",
            Self::Less => "<",
            Self::LessEqual => "<=",
            Self::More => ">",
            Self::MoreEqual => ">=",
            Self::Plus => "+",
            Self::Minus => "-",
            Self::Times => "*",
            Self::Over => "/",
            Self::Rest => "%",
            Self::Power => "**",
        }
    }
}

/// Where an expression stands. Parameters are worked out once, before the simulation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Parameter,
    Source,
}

/// What an expression may refer to, and what it turned out to need.
#[allow(missing_debug_implementations)]
pub struct Scope<'a> {
    /// Names that the library defines, in lower case: they win over constants of the same name.
    pub params: &'a BTreeSet<String>,
    pub functions: &'a BTreeSet<String>,
    /// New name of a node.
    pub node: &'a dyn Fn(&str) -> String,
    /// New name of what a current is taken of.
    pub branch: &'a dyn Fn(&str, &str) -> String,
    /// Integrals that need an element of their own, as text that is already rewritten.
    pub integrals: Vec<(String, String)>,
    /// Makes the names of helpers unique.
    pub prefix: String,
    /// Names that are defined nowhere in the part.
    pub unknown: &'a RefCell<BTreeSet<String>>,
}

/// A number with a unit as SPICE writes it: `4k7` is left to the caller, `5V`, `10mil` and `2Meg` are not.
#[must_use]
pub fn number(text: &str) -> Option<f64> {
    let (value, rest) = leading_number(text)?;
    rest.chars()
        .all(|c| c.is_ascii_alphabetic() || matches!(c, 'µ' | 'μ' | 'Ω' | '%'))
        .then(|| value * scale(rest))
}

/// `4k7` and `1R5`, as the freeware dialect takes them for resistors and capacitors.
#[must_use]
pub fn printed_number(text: &str) -> Option<f64> {
    if let Some(v) = number(text) {
        return Some(v);
    }
    let (whole, rest) = leading_number(text)?;
    let cut = rest.find(|c: char| c.is_ascii_digit())?;
    let (unit, digits) = rest.split_at(cut);
    if unit.eq_ignore_ascii_case("e") {
        // `1.3e-10E5`: what follows a number and is no unit does not count.
        return Some(whole);
    }
    let good = digits.chars().all(|c| c.is_ascii_digit())
        && !text.contains('.')
        && unit.chars().all(char::is_alphabetic);
    let unit = if unit.eq_ignore_ascii_case("r") {
        ""
    } else {
        unit
    };
    good.then(|| {
        let exponent = i32::try_from(digits.len()).unwrap_or(0);
        let part = digits.parse::<f64>().unwrap_or(0.0) / 10_f64.powi(exponent);
        (whole + part) * scale(unit)
    })
}

fn leading_number(text: &str) -> Option<(f64, &str)> {
    let bytes = text.as_bytes();
    let mut i = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let start = i;
    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    let mut digits = i - start;
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        let signed = usize::from(matches!(bytes.get(i + 1), Some(b'+' | b'-')));
        if bytes.get(i + 1 + signed).is_some_and(u8::is_ascii_digit) {
            i += 1 + signed;
            while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
        }
    }
    let value: f64 = text[..i].trim_end_matches('.').parse().ok()?;
    Some((value, &text[i..]))
}

fn scale(unit: &str) -> f64 {
    let low = unit.to_lowercase();
    if low.starts_with("meg") {
        return 1e6;
    }
    if low.starts_with("mil") {
        return 25.4e-6;
    }
    match low.chars().next() {
        Some('t') => 1e12,
        Some('g') => 1e9,
        Some('k') => 1e3,
        Some('m') => 1e-3,
        Some('u' | 'µ' | 'μ') => 1e-6,
        Some('n') => 1e-9,
        Some('p') => 1e-12,
        Some('f') => 1e-15,
        Some('%') => 1e-2,
        _ => 1.0,
    }
}

struct Reader<'a> {
    text: &'a [char],
    at: usize,
    depth: usize,
}

const TOO_DEEP: usize = 200;

/// Read an expression.
///
/// # Errors
/// What could not be read.
pub fn read(text: &str) -> Result<Expr, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut reader = Reader {
        text: &chars,
        at: 0,
        depth: 0,
    };
    let expr = reader.choice()?;
    reader.blanks();
    if reader.at < chars.len() {
        let rest: String = chars[reader.at..].iter().take(20).collect();
        return Err(format!("`{rest}` is not part of an expression"));
    }
    Ok(expr)
}

impl Reader<'_> {
    fn blanks(&mut self) {
        while self.text.get(self.at).is_some_and(|c| c.is_whitespace()) {
            self.at += 1;
        }
    }

    fn peek(&self, ahead: usize) -> Option<char> {
        self.text.get(self.at + ahead).copied()
    }

    fn takes(&mut self, c: char) -> bool {
        self.blanks();
        let hit = self.peek(0) == Some(c);
        self.at += usize::from(hit);
        hit
    }

    fn choice(&mut self) -> Result<Expr, String> {
        let condition = self.binary(0)?;
        if !self.takes('?') {
            return Ok(condition);
        }
        let yes = self.choice()?;
        if !self.takes(':') {
            return Err("`?` without `:`".to_string());
        }
        let no = self.choice()?;
        Ok(Expr::Call("if".to_string(), vec![condition, yes, no]))
    }

    fn operator(&mut self) -> Option<(Op, usize)> {
        self.blanks();
        let two = (self.peek(0)?, self.peek(1));
        Some(match two {
            ('*', Some('*')) => (Op::Power, 2),
            ('&', Some('&')) => (Op::And, 2),
            ('|', Some('|')) => (Op::Or, 2),
            ('=', Some('=')) => (Op::Equal, 2),
            ('!', Some('=')) | ('<', Some('>')) => (Op::Unequal, 2),
            ('<', Some('=')) => (Op::LessEqual, 2),
            ('>', Some('=')) => (Op::MoreEqual, 2),
            ('&', _) => (Op::And, 1),
            ('|', _) => (Op::Or, 1),
            ('^', _) => (Op::Hat, 1),
            ('<', _) => (Op::Less, 1),
            ('>', _) => (Op::More, 1),
            ('+', _) => (Op::Plus, 1),
            ('-', _) => (Op::Minus, 1),
            ('*', _) => (Op::Times, 1),
            ('/', _) => (Op::Over, 1),
            ('%', _) => (Op::Rest, 1),
            _ => return None,
        })
    }

    fn binary(&mut self, least: u8) -> Result<Expr, String> {
        self.depth += 1;
        if self.depth > TOO_DEEP {
            return Err("it is nested too deeply".to_string());
        }
        let mut left = self.unary()?;
        while let Some((op, long)) = self.operator() {
            let from = self.at;
            // Whether `^` is a power shows only in what follows, and then it binds like one.
            let op = if op == Op::Hat && self.is_power_hat(from + long, &left) {
                Op::Power
            } else {
                op
            };
            if op.binds() <= least {
                break;
            }
            self.at += long;
            let right = self.binary(op.binds())?;
            let op = if op == Op::Hat { Op::Xor } else { op };
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        self.depth -= 1;
        Ok(left)
    }

    /// `V(2)^2` is a power; `(a > 1)^(b > 1)` and `V(a)^V(b)` compare two signals.
    fn is_power_hat(&self, at: usize, left: &Expr) -> bool {
        let mut ahead = Reader {
            text: self.text,
            at,
            depth: self.depth,
        };
        let Ok(right) = ahead.unary() else {
            return true;
        };
        !(left.is_logic() || right.is_logic() || right.has_probe())
    }

    fn unary(&mut self) -> Result<Expr, String> {
        self.blanks();
        match self.peek(0) {
            Some('-') => {
                self.at += 1;
                Ok(Expr::Negative(Box::new(self.binary(8)?)))
            }
            Some('+') => {
                self.at += 1;
                self.binary(8)
            }
            Some('!' | '~') => {
                self.at += 1;
                Ok(Expr::Not(Box::new(self.binary(8)?)))
            }
            _ => self.atom(),
        }
    }

    fn atom(&mut self) -> Result<Expr, String> {
        self.blanks();
        let Some(first) = self.peek(0) else {
            return Err("it ends too early".to_string());
        };
        for (open, close) in [('(', ')'), ('{', '}')] {
            if self.takes(open) {
                let inner = self.choice()?;
                return if self.takes(close) {
                    Ok(inner)
                } else {
                    Err(format!("`{close}` is missing"))
                };
            }
        }
        if first.is_ascii_digit() || first == '.' {
            return self.number();
        }
        if first.is_alphabetic() || matches!(first, '_' | '$' | '#' | '@') {
            return self.name();
        }
        Err(format!("`{first}` is not understood"))
    }

    fn number(&mut self) -> Result<Expr, String> {
        let rest: String = self.text[self.at..]
            .iter()
            .take_while(|c| {
                c.is_alphanumeric() || matches!(c, '.' | '_' | '+' | '-' | 'Ω' | 'µ' | 'μ')
            })
            .collect();
        let (value, tail) = leading_number(&rest).ok_or("a number is not understood")?;
        let unit: String = tail
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        let written = &rest[..rest.len() - tail.len() + unit.len()];
        self.at += written.chars().count();
        if unit.chars().any(|c| c.is_ascii_digit()) {
            return printed_number(written)
                .map(Expr::Number)
                .ok_or(format!("`{written}` is not a number"));
        }
        Ok(Expr::Number(value * scale(&unit)))
    }

    fn name(&mut self) -> Result<Expr, String> {
        let name: String = self.text[self.at..]
            .iter()
            .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '#' | '@' | '.' | ':'))
            .collect();
        // `a ? b : c` may be written without blanks.
        let name = name.trim_end_matches(':').to_string();
        self.at += name.chars().count();
        let low = name.to_ascii_lowercase();
        if self.peek(0) != Some('(') {
            self.blanks();
            if self.peek(0) != Some('(') {
                return Ok(Expr::Name(name));
            }
        }
        self.at += 1;
        if matches!(
            low.as_str(),
            "v" | "i" | "ic" | "ib" | "ie" | "id" | "ig" | "is"
        ) {
            return self.probe(low);
        }
        let mut args = Vec::new();
        if self.takes(')') {
            return Ok(Expr::Call(low, args));
        }
        loop {
            // The points of a table may stand in brackets of their own.
            let from = self.at;
            if low == "table" && !args.is_empty() && self.takes('(') {
                let x = self.choice()?;
                if self.takes(',') {
                    let y = self.choice()?;
                    if !self.takes(')') {
                        return Err("`)` is missing".to_string());
                    }
                    args.extend([x, y]);
                } else {
                    self.at = from;
                    args.push(self.choice()?);
                }
            } else {
                args.push(self.choice()?);
            }
            if self.takes(',') {
                continue;
            }
            if self.takes(')') {
                return Ok(Expr::Call(low, args));
            }
            self.blanks();
            if low != "table" || self.peek(0).is_none() {
                return Err(format!("`)` is missing after `{name}(`"));
            }
        }
    }

    fn probe(&mut self, kind: String) -> Result<Expr, String> {
        let from = self.at;
        while self.peek(0).is_some_and(|c| c != ')') {
            self.at += 1;
        }
        if self.peek(0).is_none() {
            return Err(format!("`)` is missing after `{kind}(`"));
        }
        let inside: String = self.text[from..self.at].iter().collect();
        self.at += 1;
        let names: Vec<String> = inside.split(',').map(|n| n.trim().to_string()).collect();
        if names
            .iter()
            .any(|n| n.is_empty() || n.contains(char::is_whitespace))
        {
            return Err(format!("`{kind}({inside})` is not understood"));
        }
        Ok(Expr::Probe(kind, names))
    }
}

impl Expr {
    /// Whether it is true or false, and not a voltage that stands for it.
    fn is_logic(&self) -> bool {
        match self {
            Self::Not(_) => true,
            Self::Binary(op, ..) => op.binds() <= 5,
            Self::Call(f, _) => matches!(f.as_str(), "buf" | "inv"),
            _ => false,
        }
    }

    fn has_probe(&self) -> bool {
        match self {
            Self::Number(_) | Self::Name(_) => false,
            Self::Probe(..) => true,
            Self::Call(_, args) => args.iter().any(Self::has_probe),
            Self::Negative(a) | Self::Not(a) => a.has_probe(),
            Self::Binary(_, a, b) => a.has_probe() || b.has_probe(),
        }
    }

    /// Value, if it depends on nothing.
    #[must_use]
    pub fn constant(&self) -> Option<f64> {
        match self {
            Self::Number(v) => Some(*v),
            Self::Negative(a) => a.constant().map(|v| -v),
            Self::Binary(op, a, b) => {
                let (a, b) = (a.constant()?, b.constant()?);
                match op {
                    Op::Plus => Some(a + b),
                    Op::Minus => Some(a - b),
                    Op::Times => Some(a * b),
                    Op::Over => Some(a / b),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Every current it takes, as the kind of probe and the name of the element.
    pub fn currents(&self, found: &mut Vec<(String, String)>) {
        match self {
            Self::Number(_) | Self::Name(_) => {}
            Self::Probe(kind, names) => {
                if kind != "v" {
                    found.extend(names.iter().map(|n| (kind.clone(), n.clone())));
                }
            }
            Self::Call(_, args) => args.iter().for_each(|a| a.currents(found)),
            Self::Negative(a) | Self::Not(a) => a.currents(found),
            Self::Binary(_, a, b) => {
                a.currents(found);
                b.currents(found);
            }
        }
    }

    /// Text for ngspice.
    ///
    /// # Errors
    /// The function or name that has no counterpart.
    pub fn write(&self, place: Place, scope: &mut Scope<'_>) -> Result<String, String> {
        match self {
            Self::Number(v) => Ok(plain(*v)),
            Self::Name(name) => named(name, place, scope),
            Self::Probe(kind, names) => probed(kind, names, place, scope),
            Self::Negative(a) => Ok(format!("(-{})", a.write(place, scope)?)),
            Self::Not(a) => Ok(format!("(!{})", a.truth(place, scope)?)),
            Self::Binary(Op::Power, a, b) => power(a, b, place, scope),
            Self::Binary(Op::Rest, a, b) => {
                let (a, b) = (a.write(place, scope)?, b.write(place, scope)?);
                Ok(format!("({a}-{b}*sgn({a}/{b})*floor(abs({a}/{b})))"))
            }
            Self::Binary(op, a, b) => {
                let (a, b) = if op.binds() <= 3 {
                    (a.truth(place, scope)?, b.truth(place, scope)?)
                } else {
                    (a.write(place, scope)?, b.write(place, scope)?)
                };
                Ok(format!("({a}{}{b})", op.sign()))
            }
            Self::Call(f, args) => called(f, args, place, scope),
        }
    }

    /// Text that is 0 or 1. A voltage counts as true from half a volt on.
    fn truth(&self, place: Place, scope: &mut Scope<'_>) -> Result<String, String> {
        let text = self.write(place, scope)?;
        Ok(if self.is_logic() {
            text
        } else {
            format!("({text}>0.5)")
        })
    }
}

/// A number that every parser of ngspice reads the same.
#[must_use]
pub fn plain(v: f64) -> String {
    let mut text = String::new();
    if v == 0.0 || (1e-3..1e6).contains(&v.abs()) {
        let _ = write!(text, "{v}");
    } else {
        let _ = write!(text, "{v:e}");
    }
    if v < 0.0 {
        format!("({text})")
    } else {
        text
    }
}

fn named(name: &str, place: Place, scope: &Scope<'_>) -> Result<String, String> {
    let low = name.to_ascii_lowercase();
    if scope.params.contains(&low) {
        return Ok(safe_name(name));
    }
    Ok(match low.as_str() {
        "pi" => plain(std::f64::consts::PI),
        "temp" | "temper" => "temper".to_string(),
        "vt" => "((temper+273.15)*8.6173303e-5)".to_string(),
        "gmin" => "1e-12".to_string(),
        "boltz" => "1.380649e-23".to_string(),
        "echarge" => "1.602176634e-19".to_string(),
        "kelvin" => "(-273.15)".to_string(),
        "time" if place == Place::Source => "time".to_string(),
        "time" => return Err("a parameter can't depend on time".to_string()),
        _ => {
            scope.unknown.borrow_mut().insert(name.to_string());
            safe_name(name)
        }
    })
}

/// The power of ngspice takes the size of a negative base, so an odd one needs its sign back.
fn power(a: &Expr, b: &Expr, place: Place, scope: &mut Scope<'_>) -> Result<String, String> {
    let (x, y) = (a.write(place, scope)?, b.write(place, scope)?);
    let odd = b
        .constant()
        .is_some_and(|n| ((n % 2.0).abs() - 1.0).abs() < 1e-9);
    Ok(if odd && !a.constant().is_some_and(|a| a >= 0.0) {
        format!("(sgn({x})*pow(abs({x}),{y}))")
    } else {
        format!("pow({x},{y})")
    })
}

/// `$` begins a comment in ngspice, and `:` and `#` separate parts of a name.
#[must_use]
pub fn safe_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
        } else {
            let _ = write!(out, "_x{:x}", u32::from(c));
        }
    }
    out
}

fn probed(kind: &str, names: &[String], place: Place, scope: &Scope<'_>) -> Result<String, String> {
    if place == Place::Parameter {
        return Err(format!(
            "a parameter can't depend on `{kind}({})`",
            names.join(",")
        ));
    }
    if kind != "v" {
        return Ok(format!("i({})", (scope.branch)(kind, &names[0])));
    }
    let nodes: Vec<String> = names.iter().map(|n| (scope.node)(n)).collect();
    Ok(format!("v({})", nodes.join(",")))
}

#[allow(clippy::too_many_lines)]
fn called(f: &str, args: &[Expr], place: Place, scope: &mut Scope<'_>) -> Result<String, String> {
    let wants = |n: usize| {
        if args.len() == n {
            Ok(())
        } else {
            Err(format!("`{f}` takes {n} values, not {}", args.len()))
        }
    };
    if scope.functions.contains(f) {
        let texts = args
            .iter()
            .map(|a| a.write(place, scope))
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(format!("{}({})", safe_name(f), texts.join(",")));
    }
    let mut text = |i: usize| args[i].write(place, scope);
    Ok(match f {
        "if" => {
            wants(3)?;
            let condition = args[0].truth(place, scope)?;
            let (yes, no) = (args[1].write(place, scope)?, args[2].write(place, scope)?);
            format!("ternary_fcn({condition},{yes},{no})")
        }
        "ternary_fcn" => {
            wants(3)?;
            format!("ternary_fcn({},{},{})", text(0)?, text(1)?, text(2)?)
        }
        "limit" => {
            wants(3)?;
            let x = text(0)?;
            if let (Some(a), Some(b)) = (args[1].constant(), args[2].constant()) {
                format!("min(max({x},{}),{})", plain(a.min(b)), plain(a.max(b)))
            } else {
                let (a, b) = (text(1)?, text(2)?);
                format!("min(max({x},min({a},{b})),max({a},{b}))")
            }
        }
        "pwr" => {
            wants(2)?;
            format!("pow(abs({}),{})", text(0)?, text(1)?)
        }
        "pwrs" => {
            wants(2)?;
            let x = text(0)?;
            format!("(sgn({x})*pow(abs({x}),{}))", text(1)?)
        }
        "pow" => {
            wants(2)?;
            power(&args[0], &args[1], place, scope)?
        }
        "stp" | "u" => {
            wants(1)?;
            format!("ternary_fcn({}>0,1,0)", text(0)?)
        }
        "uramp" => {
            wants(1)?;
            format!("max({},0)", text(0)?)
        }
        "buf" => {
            wants(1)?;
            format!("({}>0.5)", text(0)?)
        }
        "inv" => {
            wants(1)?;
            format!("({}<=0.5)", text(0)?)
        }
        "int" => {
            wants(1)?;
            let x = text(0)?;
            format!("(sgn({x})*floor(abs({x})))")
        }
        "round" | "nint" => {
            wants(1)?;
            let x = text(0)?;
            format!("(sgn({x})*floor(abs({x})+0.5))")
        }
        "arctan" => {
            wants(1)?;
            format!("atan({})", text(0)?)
        }
        "arcsin" => {
            wants(1)?;
            format!("asin({})", text(0)?)
        }
        "arccos" => {
            wants(1)?;
            format!("acos({})", text(0)?)
        }
        "atan2" => {
            wants(2)?;
            let (y, x) = (text(0)?, text(1)?);
            format!(
                "ternary_fcn({x}>0,atan({y}/{x}),ternary_fcn({x}<0,atan({y}/{x})+ternary_fcn({y}>=0,{pi},(-{pi})),sgn({y})*{half}))",
                pi = plain(std::f64::consts::PI),
                half = plain(std::f64::consts::FRAC_PI_2),
            )
        }
        "hypot" => {
            wants(2)?;
            format!("sqrt(pow({},2)+pow({},2))", text(0)?, text(1)?)
        }
        "m" => {
            wants(1)?;
            format!("abs({})", text(0)?)
        }
        "table" | "tbl" => {
            let x = args.first().ok_or("`table` is empty")?;
            let x = x.write(place, scope)?;
            table(&x, &args[1..], place, scope)?
        }
        "sdt" | "idt" => {
            if place == Place::Parameter {
                return Err(format!("a parameter can't use `{f}`"));
            }
            let start = match args {
                [_] => "0".to_string(),
                [_, start] => start.write(place, scope)?,
                _ => return Err(format!("`{f}` with a reset is not translated")),
            };
            let inside = args[0].write(place, scope)?;
            let node = format!("{}int{}", scope.prefix, scope.integrals.len());
            scope.integrals.push((node.clone(), inside));
            if start == "0" {
                format!("v({node})")
            } else {
                format!("(v({node})+{start})")
            }
        }
        "ddt" if place == Place::Parameter => return Err("a parameter can't use `ddt`".to_string()),
        _ if SAME.contains(&f) => {
            let least = if matches!(f, "max" | "min") { 2 } else { 1 };
            wants(least)?;
            let texts = args
                .iter()
                .map(|a| a.write(place, scope))
                .collect::<Result<Vec<_>, _>>()?;
            format!("{f}({})", texts.join(","))
        }
        _ => return Err(format!("the function `{f}` is not known")),
    })
}

/// A table that keeps its last value beyond its ends, as vendor and freeware do.
///
/// # Errors
/// Points that are missing or not in order.
pub fn table(
    x: &str,
    points: &[Expr],
    place: Place,
    scope: &mut Scope<'_>,
) -> Result<String, String> {
    if points.is_empty() || points.len() % 2 != 0 {
        return Err("a table needs pairs of values".to_string());
    }
    if points.len() == 2 {
        return points[1].write(place, scope);
    }
    let numbers: Option<Vec<f64>> = points.iter().map(Expr::constant).collect();
    let Some(numbers) = numbers.filter(|_| place == Place::Source) else {
        // ngspice wants plain numbers in its own table, so this one is spelled out.
        let texts = points
            .iter()
            .map(|p| p.write(place, scope))
            .collect::<Result<Vec<_>, _>>()?;
        let mut out = texts[texts.len() - 1].clone();
        for i in (0..texts.len() / 2 - 1).rev() {
            let (x0, y0) = (&texts[2 * i], &texts[2 * i + 1]);
            let (x1, y1) = (&texts[2 * i + 2], &texts[2 * i + 3]);
            out = format!("ternary_fcn({x}<{x1},{y0}+({y1}-{y0})*({x}-{x0})/({x1}-{x0}),{out})");
        }
        return Ok(format!("ternary_fcn({x}<={},{},{out})", texts[0], texts[1]));
    };
    let mut pairs: Vec<(f64, f64)> = numbers.chunks(2).map(|p| (p[0], p[1])).collect();
    if pairs.windows(2).all(|w| w[1].0 <= w[0].0) {
        pairs.reverse();
    }
    // A step is written as two values at one place. ngspice needs a distance between them.
    let span = (pairs[pairs.len() - 1].0 - pairs[0].0).abs().max(1e-12);
    for i in 1..pairs.len() {
        if pairs[i].0 < pairs[i - 1].0 - 1e-9 * span {
            return Err("the points of a table are not in order".to_string());
        }
        if pairs[i].0 - pairs[i - 1].0 < 1e-9 * span {
            pairs[i].0 = pairs[i - 1].0 + 1e-9 * span;
        }
    }
    let mut out = format!(
        "pwl(min(max({x},{}),{})",
        plain(pairs[0].0),
        plain(pairs[pairs.len() - 1].0)
    );
    for (a, b) in pairs {
        // Brackets around a negative number would not count as a plain one here.
        let _ = write!(out, ",{a:e},{b:e}");
    }
    out.push(')');
    Ok(out)
}
