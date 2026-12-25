//! Engineering value parser, Unicode normalizer, inline math evaluator,
//! Probium Unicode formatter, SPICE `10M` hazard guard, and E-series snapper.

use std::f64::consts::PI;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::Unit;

/// Error returned when an engineering value or inline expression cannot be parsed.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ValueError {
    #[error("empty value")]
    Empty,
    #[error("placeholder value `{0}` is not a concrete electrical quantity")]
    Placeholder(String),
    #[error("invalid engineering value `{0}`")]
    InvalidSyntax(String),
    #[error("division by zero in expression `{0}`")]
    DivisionByZero(String),
    #[error("non-finite result in expression `{0}`")]
    NonFinite(String),
}

/// Parsed engineering value with SPICE pitfall metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedValue {
    pub value: f64,
    pub unit: Option<Unit>,
    /// True when the user wrote uppercase `M` (e.g. `10M`), which SPICE treats as `10e-3` (milli)
    /// rather than `10e6` (Mega).
    pub spice_milli_mega_hazard: bool,
    /// Suggested replacement string when `spice_milli_mega_hazard` is true (e.g. `10Meg`).
    pub suggested_fix: Option<String>,
    /// Original normalized formula when evaluated from an inline expression (e.g. `5V/20mA`).
    pub source_formula: Option<String>,
}

/// Normalize copied datasheet / keyboard Unicode into clean ASCII engineering syntax:
/// `µ`/`μ` → `u`, `Ω`/`Ω` → `ohm` (preserving Ohm unit for Mega disambiguation),
/// `−` (U+2212) → `-`, thin/NBSP spaces → space.
#[must_use]
pub fn normalize_engineering_input(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    for ch in raw.trim().chars() {
        match ch {
            '\u{00B5}' | '\u{03BC}' => out.push('u'),       // µ, μ
            '\u{2126}' | '\u{03A9}' => out.push_str("ohm"), // Ω, Ω
            '\u{2212}' => out.push('-'),                    // true minus −
            '\u{00A0}' | '\u{2009}' | '\u{202F}' => out.push(' '),
            _ => out.push(ch),
        }
    }
    out.trim().to_string()
}

/// Returns true if the trimmed string is an unpopulated schematic placeholder (`~`, `?`, `R`, `TBD`, etc.).
#[must_use]
pub fn is_placeholder(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() {
        return true;
    }
    matches!(
        t.to_ascii_uppercase().as_str(),
        "~" | "?"
            | "??"
            | "TBD"
            | "TBA"
            | "VAL"
            | "VALUE"
            | "R"
            | "C"
            | "L"
            | "D"
            | "Q"
            | "M"
            | "U"
    )
}

/// Parse a real-world KiCad schematic component value string such as `"100nF 50V X7R"`,
/// `"10k 1%"`, `"4k7Ω"`, `"10uF/16V"`, `"10k-1%"`, or `"1M"` (treating uppercase `M` on
/// resistors as Megaohm when `treat_uppercase_m_as_mega` is true).
pub fn parse_kicad_component_value(
    raw: &str,
    treat_uppercase_m_as_mega: bool,
) -> Result<ParsedValue, ValueError> {
    let norm = normalize_engineering_input(raw);
    if norm.is_empty() {
        return Err(ValueError::Empty);
    }
    if is_placeholder(&norm) {
        return Err(ValueError::Placeholder(norm));
    }

    // 1. Strip rating-slash annotations like `10uF/16V`, `100n/50V/X7R`, `10k/0.25W`
    //    (only when RHS looks like a voltage/wattage/dielectric/tolerance rating, NOT math like `5V/20mA`)
    let primary_candidate = extract_kicad_primary_token(&norm);

    // 2. Try direct single-literal parse on the primary token first
    if let Some(parsed) = parse_leading_r(&primary_candidate) {
        return Ok(parsed);
    }
    if let Ok(mut parsed) = parse_single_literal(&primary_candidate) {
        if treat_uppercase_m_as_mega && parsed.spice_milli_mega_hazard {
            // In KiCad schematics, `1M` / `10M` / `2M2` on a resistor means Megaohm (1e6), not milli!
            parsed.value *= 1e9;
            parsed.spice_milli_mega_hazard = false;
            parsed.suggested_fix = None;
        }
        return Ok(parsed);
    }

    // 3. Fall back to full expression evaluator (e.g. `5V / 20mA`, `1 / (2 * pi * 10k * 10n)`)
    let mut parsed = parse_engineering_value(&norm)?;
    if treat_uppercase_m_as_mega && parsed.spice_milli_mega_hazard {
        parsed.value *= 1e9;
        parsed.spice_milli_mega_hazard = false;
        parsed.suggested_fix = None;
    }
    Ok(parsed)
}

/// The value inside a library part name: `10K` from `R1206_10K_1%_0.25W`. `None` if `raw` is a plain
/// value already, or holds none.
#[must_use]
pub fn value_in_part_name(raw: &str) -> Option<String> {
    let norm = normalize_engineering_input(raw);
    if norm.is_empty() || is_placeholder(&norm) || parse_single_literal(&norm).is_ok() {
        return None;
    }
    let token = extract_kicad_primary_token(&norm);
    let readable = parse_leading_r(&token).is_some() || parse_single_literal(&token).is_ok();
    (token.len() < norm.len() && readable).then_some(token)
}

/// RKM code with the decimal point first: `R47` = 0.47 Ω, `R005` = 5 mΩ. Longer digit runs are
/// package codes (`R0402`, `R1206`), not values.
fn parse_leading_r(token: &str) -> Option<ParsedValue> {
    let digits = token.strip_prefix(['R', 'r'])?;
    if digits.is_empty() || digits.len() > 3 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(ParsedValue {
        value: format!("0.{digits}").parse().ok()?,
        unit: Some(Unit::Ohm),
        spice_milli_mega_hazard: false,
        suggested_fix: None,
        source_formula: None,
    })
}

/// `330R` from `4x330R`, an array of equal parts.
fn each_of_several(token: &str) -> Option<&str> {
    let (count, each) = token.split_once(['x', 'X'])?;
    let is_count = matches!(count.parse::<u8>(), Ok(2..=16));
    // `4x4` is a size.
    let is_value = each.contains(|c: char| c.is_ascii_alphabetic());
    (is_count && is_value && parse_single_literal(each).is_ok()).then_some(each)
}

/// A voltage capacitors are sold for, written without its unit as in `100n/50`.
fn is_voltage_rating(token: &str) -> bool {
    matches!(
        token,
        "4" | "6.3"
            | "10"
            | "16"
            | "25"
            | "35"
            | "50"
            | "63"
            | "100"
            | "200"
            | "250"
            | "400"
            | "450"
            | "500"
            | "630"
            | "1000"
            | "2000"
    )
}

fn extract_kicad_primary_token(norm: &str) -> String {
    // 0. Normalize European comma decimals (`4,7K` -> `4.7K`, `2,2uF` -> `2.2uF`)
    let mut eu_norm = String::with_capacity(norm.len());
    let chars: Vec<char> = norm.chars().collect();
    for (idx, &ch) in chars.iter().enumerate() {
        if ch == ','
            && idx > 0
            && idx + 1 < chars.len()
            && chars[idx - 1].is_ascii_digit()
            && chars[idx + 1].is_ascii_digit()
        {
            eu_norm.push('.');
        } else {
            eu_norm.push(ch);
        }
    }
    let norm = eu_norm.as_str();

    // 1. Handle slash-separated production BOM strings (`1.0uH/4.2A/DCR=35mR/...`, `220k/R0402`, `10uF/16V`, `4.99k/1%`)
    if norm.contains('/') {
        let parts: Vec<&str> = norm.split('/').collect();
        if let Some(first) = parts.first().map(|s| s.trim()) {
            let second = parts.get(1).map_or("", |s| s.trim());
            let second_up = second.to_ascii_uppercase();
            let second_is_bom_meta = second_up.ends_with('V')
                || second_up.ends_with("WV")
                || second_up.ends_with('W')
                || second_up.ends_with('A')
                || second_up.ends_with('%')
                || second_up.contains('=')
                || second_up.contains('X')
                || second_up.starts_with("R0")
                || second_up.starts_with("C0")
                || second_up.starts_with("L0")
                || second_up.starts_with("R1")
                || second_up.starts_with("C1")
                || matches!(
                    second_up.as_str(),
                    "X7R" | "X5R" | "C0G" | "NP0" | "Y5V" | "0402" | "0603" | "0805" | "1206"
                )
                || (first.contains(['p', 'n', 'u', 'P', 'N', 'U']) && is_voltage_rating(second))
                || parts.len() >= 3
                || parse_single_literal(second).is_err();
            // Do not break genuine math division expressions with whitespace like `5V / 20mA`
            let is_math_div = norm.contains(" / ");
            // but `10 / 2W pulse`, `100R / 300 W` and `2.2n / safety Y1` state a rating.
            let word = second_up.split_whitespace().next().unwrap_or("");
            let states_rating = word.ends_with(['W', '%'])
                || second_up.replace(' ', "").ends_with('W')
                || (word.len() > 2 && word.bytes().all(|b| b.is_ascii_alphabetic()));
            if (if is_math_div {
                states_rating
            } else {
                second_is_bom_meta
            }) && parse_single_literal(first).is_ok()
            {
                return first.to_string();
            }
        }
    }

    // 2. Handle underscore-delimited manufacturer part strings (`CTEB_2.2UF_35V_10%`, `R1206_10K_1%_0.25W_100PPM`)
    if norm.contains('_') && parse_single_literal(norm).is_err() {
        let mut fallback_tok: Option<String> = None;
        for tok in norm.split(['_', '/', ' ']) {
            let t = tok.trim();
            if t.is_empty() {
                continue;
            }
            if let Some(each) = each_of_several(t) {
                return each.to_string();
            }
            if let Ok(p) = parse_single_literal(t) {
                if matches!(p.unit, Some(Unit::Ohm | Unit::Farad | Unit::Henry)) {
                    return t.to_string();
                }
                if p.unit.is_none()
                    && fallback_tok.is_none()
                    && !matches!(t, "0201" | "0402" | "0603" | "0805" | "1206" | "2512")
                {
                    fallback_tok = Some(t.to_string());
                }
            }
        }
        if let Some(fb) = fallback_tok {
            return fb;
        }
    }

    // Take first whitespace-delimited token if trailing tokens are BOM specs (e.g. `100nF 50V X7R`, `10k 1%`)
    let tokens: Vec<&str> = norm.split_whitespace().collect();
    let head = if tokens.len() >= 2 {
        // Don't split genuine math expressions like `5V / 20mA` or `10k + 4.7k`
        let second = tokens[1];
        if matches!(second, "+" | "-" | "*" | "/" | "^") {
            return norm.to_string();
        }
        // Keep `<num> <unit>` pairs like `4.7 uF` or `10 kOhm` intact!
        if tokens[0]
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'+' | b'-' | b'e' | b'E'))
            && parse_single_literal(&format!("{}{}", tokens[0], second)).is_ok()
        {
            return format!("{}{}", tokens[0], second);
        }
        tokens[0]
    } else {
        norm
    };

    // Handle `10uF/16V`, `100n/50V/X7R`, `4.7u/25V`, `10k/0.25W`
    if let Some((lhs, rhs)) = head.split_once('/') {
        let rhs_first = rhs.split('/').next().unwrap_or("");
        let rhs_up = rhs_first.to_ascii_uppercase();
        let rhs_is_rating = rhs_up.ends_with('V')
            || rhs_up.ends_with("WV")
            || rhs_up.ends_with('W')
            || rhs_up.ends_with('A')
            || rhs_up.ends_with('%')
            || matches!(
                rhs_up.as_str(),
                "X7R" | "X5R" | "C0G" | "NP0" | "Y5V" | "0402" | "0603" | "0805" | "1206"
            );
        if rhs_is_rating && parse_single_literal(lhs).is_ok() {
            return lhs.to_string();
        }
    }

    // Handle `10k-1%` or `100nF-10%`
    if let Some((lhs, rhs)) = head.rsplit_once('-') {
        if !lhs.is_empty()
            && !lhs.ends_with(['e', 'E'])
            && (rhs.ends_with('%')
                || rhs.eq_ignore_ascii_case("X7R")
                || rhs.eq_ignore_ascii_case("X5R")
                || rhs.eq_ignore_ascii_case("C0G"))
            && parse_single_literal(lhs).is_ok()
        {
            return lhs.to_string();
        }
    }

    head.to_string()
}

/// Parse an engineering literal (`10k`, `4k7`, `4.7 µF`, `1e-6`, `10M`) or inline arithmetic
/// expression (`5V / 20mA`, `1 / (2 * pi * 10k * 10n)`).
pub fn parse_engineering_value(raw: &str) -> Result<ParsedValue, ValueError> {
    let norm = normalize_engineering_input(raw);
    if norm.is_empty() {
        return Err(ValueError::Empty);
    }
    if is_placeholder(&norm) {
        return Err(ValueError::Placeholder(norm));
    }

    if let Some(parsed) = parse_leading_r(&norm) {
        return Ok(parsed);
    }

    // Try fast single-literal parse first; if operators are present, invoke expression evaluator.
    if !contains_binary_operator(&norm) {
        return parse_single_literal(&norm);
    }

    let mut parser = MathParser::new(&norm);
    let (val, hazard, fix) = parser.parse_expr()?;
    parser.skip_ws();
    if parser.pos < parser.src.len() {
        return Err(ValueError::InvalidSyntax(norm));
    }
    if !val.is_finite() {
        return Err(ValueError::NonFinite(norm));
    }
    Ok(ParsedValue {
        value: val,
        unit: None,
        spice_milli_mega_hazard: hazard,
        suggested_fix: fix,
        source_formula: Some(norm),
    })
}

fn contains_binary_operator(s: &str) -> bool {
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if matches!(b, b'*' | b'/' | b'(' | b')' | b'^') {
            return true;
        }
        if (b == b'+' || b == b'-') && i > 0 {
            let prev = bytes[i - 1];
            if prev != b'e' && prev != b'E' {
                return true;
            }
        }
    }
    false
}

fn parse_single_literal(s: &str) -> Result<ParsedValue, ValueError> {
    let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return Err(ValueError::Empty);
    }

    // Check RKM notation like 4k7, 10R5, 2u2, 1M5, 100n
    if let Some(parsed) = try_parse_rkm(&compact) {
        return Ok(parsed);
    }

    // Split numeric prefix (including optional sign and scientific exponent) from suffix
    let bytes = compact.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let mut has_digit = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        has_digit = true;
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            has_digit = true;
            i += 1;
        }
    }
    if !has_digit {
        return Err(ValueError::InvalidSyntax(s.to_string()));
    }
    // Scientific exponent e.g. 1e-6 or 2.2E+3
    let exp_start = i;
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        let mut exp_digits = false;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            exp_digits = true;
            j += 1;
        }
        if exp_digits {
            i = j;
        } else {
            i = exp_start;
        }
    }

    let num_str = &compact[..i];
    let suffix = &compact[i..];
    let base: f64 = num_str
        .parse()
        .map_err(|_| ValueError::InvalidSyntax(s.to_string()))?;

    let (scale, unit, hazard, fix) = parse_suffix(num_str, suffix)?;
    let val = base * scale;
    if !val.is_finite() {
        return Err(ValueError::NonFinite(s.to_string()));
    }
    Ok(ParsedValue {
        value: val,
        unit,
        spice_milli_mega_hazard: hazard,
        suggested_fix: fix,
        source_formula: None,
    })
}

fn try_parse_rkm(compact: &str) -> Option<ParsedValue> {
    // Matches patterns like 4k7, 4k7ohm, 2u2, 2u2F, 10R5, 3M3, 1n5F (digits + single letter + digits + optional unit tail)
    let bytes = compact.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let start_digits = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == start_digits || i >= bytes.len() {
        return None;
    }
    let letter = bytes[i] as char;
    let frac_start = i + 1;
    let mut j = frac_start;
    while j < bytes.len() && bytes[j].is_ascii_digit() {
        j += 1;
    }
    let frac_digits = &compact[frac_start..j];
    if frac_digits.is_empty() {
        return None;
    }
    let tail = &compact[j..];
    let tail_unit = parse_unit_tail(&tail.to_ascii_lowercase()).ok()?;
    let (scale, default_unit, hazard, fix) = match letter {
        'R' | 'r' => (1.0, Some(Unit::Ohm), false, None),
        'k' | 'K' => (1e3, None, false, None),
        'm' => (1e-3, None, false, None),
        'M' => {
            if matches!(
                tail_unit,
                Some(Unit::Ohm | Unit::Hertz | Unit::Volt | Unit::Watt | Unit::Ampere)
            ) {
                (1e6, tail_unit, false, None)
            } else {
                (
                    1e-3,
                    None,
                    true,
                    Some(format!("{}.{}Meg", &compact[..i], frac_digits)),
                )
            }
        }
        'u' | 'U' => (1e-6, None, false, None),
        'n' | 'N' => (1e-9, None, false, None),
        'p' | 'P' => (1e-12, None, false, None),
        'f' | 'F' => (1e-15, None, false, None),
        'g' | 'G' => (1e9, None, false, None),
        _ => return None,
    };
    let num_str = format!("{}.{}", &compact[..i], frac_digits);
    let base: f64 = num_str.parse().ok()?;
    Some(ParsedValue {
        value: base * scale,
        unit: tail_unit.or(default_unit),
        spice_milli_mega_hazard: hazard,
        suggested_fix: fix,
        source_formula: None,
    })
}

fn parse_suffix(
    num_str: &str,
    suffix: &str,
) -> Result<(f64, Option<Unit>, bool, Option<String>), ValueError> {
    if suffix.is_empty() {
        return Ok((1.0, None, false, None));
    }

    let lower = suffix.to_ascii_lowercase();
    // Handle `meg` explicitly before single-char `m`
    if let Some(rem) = lower.strip_prefix("meg") {
        let unit = parse_unit_tail(rem)?;
        return Ok((1e6, unit, false, None));
    }
    // Check bare unit with no SI prefix first (e.g., `10V`, `5A`, `100Hz`, `47F`, `100ohm`, `25C`, `50%`)
    if let Ok(Some(u)) = parse_unit_tail(&lower) {
        if !matches!(lower.as_str(), "f" | "m") {
            return Ok((1.0, Some(u), false, None));
        }
    }

    let first = suffix.chars().next().unwrap_or('\0');
    let rest_lower = suffix[first.len_utf8()..].to_ascii_lowercase();

    // Special case: standalone `F` (Farad) vs `f` (femto) when no unit tail follows
    if suffix == "F" {
        return Ok((1.0, Some(Unit::Farad), false, None));
    }

    let (scale, hazard, fix) = match first {
        'f' | 'F' => (1e-15, false, None),
        'p' | 'P' => (1e-12, false, None),
        'n' | 'N' => (1e-9, false, None),
        'u' | 'U' => (1e-6, false, None),
        'm' => (1e-3, false, None),
        'M' => {
            // Explicit SI unit after uppercase M (e.g., `1 MΩ`, `10 MHz`, `2 MV`) unambiguously
            // means Mega in human engineering notation; bare `10M` triggers the SPICE milli hazard.
            if matches!(rest_lower.as_str(), "ohm" | "ohms" | "hz" | "v" | "w" | "a") {
                (1e6, false, None)
            } else {
                (1e-3, true, Some(format!("{num_str}Meg{}", &suffix[1..])))
            }
        }
        'k' | 'K' => (1e3, false, None),
        'g' | 'G' => (1e9, false, None),
        't' | 'T' => (1e12, false, None),
        _ => {
            if let Ok(Some(u)) = parse_unit_tail(&lower) {
                return Ok((1.0, Some(u), false, None));
            }
            return Err(ValueError::InvalidSyntax(format!("{num_str}{suffix}")));
        }
    };

    let unit = parse_unit_tail(&rest_lower)?;
    Ok((scale, unit, hazard, fix))
}

fn parse_unit_tail(tail: &str) -> Result<Option<Unit>, ValueError> {
    match tail {
        "" => Ok(None),
        "v" | "volt" | "volts" => Ok(Some(Unit::Volt)),
        "a" | "amp" | "amps" => Ok(Some(Unit::Ampere)),
        "w" | "watt" | "watts" => Ok(Some(Unit::Watt)),
        "r" | "ohm" | "ohms" => Ok(Some(Unit::Ohm)),
        "f" | "farad" => Ok(Some(Unit::Farad)),
        "h" | "henry" => Ok(Some(Unit::Henry)),
        "s" | "sec" => Ok(Some(Unit::Second)),
        "hz" => Ok(Some(Unit::Hertz)),
        "db" => Ok(Some(Unit::Decibel)),
        "deg" | "\u{00b0}" => Ok(Some(Unit::Degree)),
        "c" | "\u{00b0}c" => Ok(Some(Unit::Celsius)),
        "j" => Ok(Some(Unit::Joule)),
        "%" => Ok(Some(Unit::Percent)),
        _ => Err(ValueError::InvalidSyntax(tail.to_string())),
    }
}

/// Recursive-descent arithmetic evaluator supporting `+`, `-`, `*`, `/`, `^`, `(...)`, `pi`, and SI literals.
struct MathParser<'a> {
    src: &'a str,
    pos: usize,
    hazard: bool,
    fix: Option<String>,
}

impl<'a> MathParser<'a> {
    const fn new(src: &'a str) -> Self {
        Self {
            src,
            pos: 0,
            hazard: false,
            fix: None,
        }
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.src.as_bytes().get(self.pos) {
            if b.is_ascii_whitespace() {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.src.as_bytes().get(self.pos).copied()
    }

    fn parse_expr(&mut self) -> Result<(f64, bool, Option<String>), ValueError> {
        let mut lhs = self.parse_term()?;
        while let Some(op) = self.peek() {
            if op == b'+' || op == b'-' {
                self.pos += 1;
                let rhs = self.parse_term()?;
                lhs = if op == b'+' { lhs + rhs } else { lhs - rhs };
            } else {
                break;
            }
        }
        Ok((lhs, self.hazard, self.fix.clone()))
    }

    fn parse_term(&mut self) -> Result<f64, ValueError> {
        let mut lhs = self.parse_power()?;
        while let Some(op) = self.peek() {
            if op == b'*' || op == b'/' {
                self.pos += 1;
                let rhs = self.parse_power()?;
                if op == b'*' {
                    lhs *= rhs;
                } else {
                    if rhs == 0.0 {
                        return Err(ValueError::DivisionByZero(self.src.to_string()));
                    }
                    lhs /= rhs;
                }
            } else {
                break;
            }
        }
        Ok(lhs)
    }

    fn parse_power(&mut self) -> Result<f64, ValueError> {
        let base = self.parse_unary()?;
        if self.peek() == Some(b'^') {
            self.pos += 1;
            let exp = self.parse_power()?;
            Ok(base.powf(exp))
        } else {
            Ok(base)
        }
    }

    fn parse_unary(&mut self) -> Result<f64, ValueError> {
        match self.peek() {
            Some(b'+') => {
                self.pos += 1;
                self.parse_unary()
            }
            Some(b'-') => {
                self.pos += 1;
                Ok(-self.parse_unary()?)
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<f64, ValueError> {
        if self.peek() == Some(b'(') {
            self.pos += 1;
            let (val, _, _) = self.parse_expr()?;
            if self.peek() != Some(b')') {
                return Err(ValueError::InvalidSyntax(self.src.to_string()));
            }
            self.pos += 1;
            return Ok(val);
        }

        self.skip_ws();
        let start = self.pos;
        let bytes = self.src.as_bytes();
        // Check `pi` constant
        if self.src[start..].len() >= 2
            && self.src[start..start + 2].eq_ignore_ascii_case("pi")
            && !bytes.get(start + 2).is_some_and(u8::is_ascii_alphanumeric)
        {
            self.pos = start + 2;
            return Ok(PI);
        }

        // Consume token up to delimiter / binary operator (keeping scientific sign e-6 intact)
        while self.pos < bytes.len() {
            let b = bytes[self.pos];
            if b.is_ascii_whitespace() || matches!(b, b'*' | b'/' | b'(' | b')' | b'^') {
                break;
            }
            if (b == b'+' || b == b'-') && self.pos > start {
                let prev = bytes[self.pos - 1];
                if prev != b'e' && prev != b'E' {
                    break;
                }
            }
            self.pos += 1;
        }
        if self.pos == start {
            return Err(ValueError::InvalidSyntax(self.src.to_string()));
        }
        let tok = &self.src[start..self.pos];
        let parsed = parse_single_literal(tok)?;
        if parsed.spice_milli_mega_hazard {
            self.hazard = true;
            if self.fix.is_none() {
                self.fix = parsed.suggested_fix;
            }
        }
        Ok(parsed.value)
    }
}

/// Format an `f64` quantity using Probium's authentic Unicode engineering typography
/// (`−3.24 V`, `4.70 kΩ`, `100 nF`, `12.4 µs`).
#[must_use]
pub fn format_engineering(value: f64, unit: Unit) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() {
            "\u{2212}\u{221E}".to_string()
        } else {
            "\u{221E}".to_string()
        };
    }

    let unit_sym = unit.symbol();
    if matches!(
        unit,
        Unit::Decibel | Unit::Degree | Unit::Celsius | Unit::Percent
    ) {
        let sign = if value < 0.0 { "\u{2212}" } else { "" };
        let abs = value.abs();
        return if matches!(unit, Unit::Degree | Unit::Percent) {
            format!("{sign}{abs:.2}{unit_sym}")
        } else {
            format!("{sign}{abs:.2} {unit_sym}")
        };
    }

    // Below these it is what is left of the solver's rounding, not a reading.
    let rounding = match unit {
        Unit::Volt | Unit::Watt => 1e-12,
        Unit::Ampere => 1e-15,
        _ => 0.0,
    };
    if value == 0.0 || value.abs() < rounding {
        return if unit_sym.is_empty() {
            "0".to_string()
        } else {
            format!("0 {unit_sym}")
        };
    }

    let sign = if value < 0.0 { "\u{2212}" } else { "" };
    let abs = value.abs();

    let prefixes: [(f64, &str); 9] = [
        (1e12, "T"),
        (1e9, "G"),
        (1e6, "M"),
        (1e3, "k"),
        (1.0, ""),
        (1e-3, "m"),
        (1e-6, "\u{00B5}"), // µ
        (1e-9, "n"),
        (1e-12, "p"),
    ];

    let mut chosen_scale = 1e-15;
    let mut chosen_prefix = "f";
    for (scale, pref) in prefixes {
        if abs >= scale * 0.999_999_5 {
            chosen_scale = scale;
            chosen_prefix = pref;
            break;
        }
    }

    let scaled = abs / chosen_scale;
    let formatted_num = if scaled >= 100.0 {
        format!("{scaled:.1}")
    } else if scaled >= 10.0 {
        format!("{scaled:.2}")
    } else {
        format!("{scaled:.3}")
    };
    let trimmed = trim_trailing_zeros(&formatted_num);

    if chosen_prefix.is_empty() && unit_sym.is_empty() {
        format!("{sign}{trimmed}")
    } else {
        format!("{sign}{trimmed} {chosen_prefix}{unit_sym}")
    }
}

fn trim_trailing_zeros(s: &str) -> &str {
    if !s.contains('.') {
        return s;
    }
    let trimmed = s.trim_end_matches('0');
    trimmed.strip_suffix('.').unwrap_or(trimmed)
}

/// A part's value as one would write it on a schematic: `4.7k`, `18p`, `2.2Meg`. SPICE reads it the
/// same way, which it would not with `M`.
#[must_use]
pub fn part_value_text(value: f64) -> String {
    const STEPS: [(f64, &str); 8] = [
        (1e9, "G"),
        (1e6, "Meg"),
        (1e3, "k"),
        (1.0, ""),
        (1e-3, "m"),
        (1e-6, "u"),
        (1e-9, "n"),
        (1e-12, "p"),
    ];
    let size = value.abs();
    // A value a hair under a step belongs to it: 999.9999 is 1k.
    let (scale, suffix) = STEPS
        .into_iter()
        .find(|(scale, _)| size >= scale * 0.99995)
        .unwrap_or(if size == 0.0 { STEPS[3] } else { STEPS[7] });
    let digits = format!("{:.3}", value / scale);
    format!(
        "{}{suffix}",
        digits.trim_end_matches('0').trim_end_matches('.')
    )
}

/// Standard IEC 60063 preferred component value series.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ESeries {
    E12,
    E24,
    E96,
    E192,
}

const E12_MANTISSAS: &[f64] = &[1.0, 1.2, 1.5, 1.8, 2.2, 2.7, 3.3, 3.9, 4.7, 5.6, 6.8, 8.2];

const E24_MANTISSAS: &[f64] = &[
    1.0, 1.1, 1.2, 1.3, 1.5, 1.6, 1.8, 2.0, 2.2, 2.4, 2.7, 3.0, 3.3, 3.6, 3.9, 4.3, 4.7, 5.1, 5.6,
    6.2, 6.8, 7.5, 8.2, 9.1,
];

impl ESeries {
    fn mantissas(self) -> Vec<f64> {
        match self {
            Self::E12 => E12_MANTISSAS.to_vec(),
            Self::E24 => E24_MANTISSAS.to_vec(),
            Self::E96 => (0_u32..96)
                .map(|i| (10_f64.powf(f64::from(i) / 96.0) * 100.0).round() / 100.0)
                .collect(),
            Self::E192 => (0_u32..192)
                .map(|i| (10_f64.powf(f64::from(i) / 192.0) * 100.0).round() / 100.0)
                .collect(),
        }
    }

    /// Snap a positive value to the nearest IEC standard value (logarithmic distance).
    #[must_use]
    pub fn snap(self, value: f64) -> f64 {
        if !value.is_finite() || value <= 0.0 {
            return value;
        }
        let table = self.mantissas();
        let exp = value.log10().floor();
        let mut best_val = value;
        let mut best_err = f64::INFINITY;
        for d in [-1.0, 0.0, 1.0] {
            let decade = 10_f64.powf(exp + d);
            for &m in &table {
                let cand = m * decade;
                let err = (cand.ln() - value.ln()).abs();
                if err < best_err {
                    best_err = err;
                    best_val = cand;
                }
            }
        }
        best_val
    }

    /// The smallest standard value that is not below `value`.
    #[must_use]
    pub fn at_least(self, value: f64) -> f64 {
        let near = self.snap(value);
        if near >= value * (1.0 - 1e-9) {
            near
        } else {
            self.step(near, 1)
        }
    }

    /// Step a positive value by `delta_steps` standard values (for `⌥+Scroll` E24 tuning).
    #[must_use]
    pub fn step(self, value: f64, delta_steps: i32) -> f64 {
        if !value.is_finite() || value <= 0.0 || delta_steps == 0 {
            return value;
        }
        let table = self.mantissas();
        let len = i32::try_from(table.len()).unwrap_or(24);
        let exp = value.log10().floor();
        // Find nearest index in [0..len)
        let mut best_idx = 0_i32;
        let mut best_dec_off = 0_i32;
        let mut best_err = f64::INFINITY;
        for d in -1..=1 {
            let decade = 10_f64.powf(exp + f64::from(d));
            for (idx, &m) in table.iter().enumerate() {
                let cand = m * decade;
                let err = (cand.ln() - value.ln()).abs();
                if err < best_err {
                    best_err = err;
                    best_idx = i32::try_from(idx).unwrap_or(0);
                    best_dec_off = d;
                }
            }
        }
        let total = best_idx + delta_steps;
        let new_dec_shift = total.div_euclid(len);
        let new_idx = usize::try_from(total.rem_euclid(len)).unwrap_or(0);
        let final_exp = exp + f64::from(best_dec_off + new_dec_shift);
        table[new_idx] * 10_f64.powf(final_exp)
    }

    /// Jump full decades (for `⌥⇧+Scroll`).
    #[must_use]
    pub fn step_decade(value: f64, delta_decades: i32) -> f64 {
        if !value.is_finite() || value <= 0.0 {
            return value;
        }
        value * 10_f64.powi(delta_decades)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_array_is_worth_one_of_its_parts() {
        let of = |raw| parse_kicad_component_value(raw, true).map(|p| p.value);
        assert_eq!(of("R_4x330R_0402_array"), Ok(330.0));
        assert_eq!(of("R_4x2k2_0201_array"), Ok(2200.0));
        assert_eq!(of("R_4x0R_0201_array"), Ok(0.0));
        assert_eq!(of("R_1M_0402"), Ok(1e6));
        assert!(of("L_4x4_NR4018").is_err());
    }

    #[test]
    fn a_rating_after_a_spaced_slash_is_not_a_division() {
        for (text, value) in [
            ("10 / 2W pulse", 10.0),
            ("100R / 300 W", 100.0),
            ("2.2n / safety Y1", 2.2e-9),
            ("5V / 20mA", 250.0),
        ] {
            let got = parse_kicad_component_value(text, true).unwrap().value;
            assert!((got / value - 1.0).abs() < 1e-9, "{text}: {got}");
        }
    }

    #[test]
    fn a_capacitor_with_a_bare_voltage_rating_is_not_a_division() {
        let value = |s| parse_kicad_component_value(s, false).unwrap().value;
        for (text, want) in [
            ("100n/50", 100e-9),
            ("10u/16", 10e-6),
            ("4u7/6.3", 4.7e-6),
            ("22\u{b5}/25", 22e-6),
        ] {
            assert!(
                (value(text) - want).abs() < want * 1e-9,
                "{text} = {}",
                value(text)
            );
        }
        // Not a rating, or clearly a sum.
        for (text, want) in [("100n/2", 50e-9), ("100n / 50", 2e-9), ("10k/50", 200.0)] {
            assert!(
                (value(text) - want).abs() < want * 1e-9,
                "{text} = {}",
                value(text)
            );
        }
    }

    #[test]
    fn parses_si_rkm_unicode_and_inline_math() {
        let p = parse_engineering_value("4.7 \u{00B5}F").unwrap();
        assert!((p.value - 4.7e-6).abs() < 1e-18);
        assert_eq!(p.unit, Some(Unit::Farad));
        assert!(!p.spice_milli_mega_hazard);

        let rkm = parse_engineering_value("4k7").unwrap();
        assert!((rkm.value - 4700.0).abs() < 1e-9);

        let ohm = parse_engineering_value("10R5").unwrap();
        assert!((ohm.value - 10.5).abs() < 1e-9);
        assert_eq!(ohm.unit, Some(Unit::Ohm));

        let neg = parse_engineering_value("\u{2212}3.24 V").unwrap();
        assert!((neg.value + 3.24).abs() < 1e-12);

        let math = parse_engineering_value("5V / 20mA").unwrap();
        assert!((math.value - 250.0).abs() < 1e-9);
        assert!(math.source_formula.is_some());

        let fc = parse_engineering_value("1 / (2 * pi * 10k * 10n)").unwrap();
        assert!((fc.value - 1_591.549_430_918_953_5).abs() < 1e-6);
    }

    #[test]
    fn reads_rkm_values_that_start_with_r_but_not_package_codes() {
        for (text, ohms) in [
            ("R47", 0.47),
            ("r1", 0.1),
            ("R005", 0.005),
            ("R47 1%", 0.47),
        ] {
            let got = parse_kicad_component_value(text, true).unwrap();
            assert!((got.value - ohms).abs() < 1e-12, "{text}");
            assert_eq!(got.unit, Some(Unit::Ohm));
        }
        for text in ["R", "R0402", "R1206", "RED"] {
            assert!(parse_kicad_component_value(text, true).is_err(), "{text}");
        }
        let bom = parse_kicad_component_value("R1206_10K_1%", true).unwrap();
        assert!((bom.value - 10_000.0).abs() < 1e-9);
    }

    #[test]
    fn flags_spice_10m_hazard_and_rejects_placeholders() {
        let m = parse_engineering_value("10M").unwrap();
        assert!((m.value - 10e-3).abs() < 1e-12);
        assert!(m.spice_milli_mega_hazard);
        assert_eq!(m.suggested_fix.as_deref(), Some("10Meg"));

        let meg = parse_engineering_value("10Meg").unwrap();
        assert!((meg.value - 10e6).abs() < 1e-6);
        assert!(!meg.spice_milli_mega_hazard);

        assert!(matches!(
            parse_engineering_value("~"),
            Err(ValueError::Placeholder(_))
        ));
        assert!(matches!(
            parse_engineering_value("5 / 0"),
            Err(ValueError::DivisionByZero(_))
        ));
    }

    #[test]
    fn formats_probium_unicode_and_roundtrips_decades() {
        assert_eq!(format_engineering(-3.24, Unit::Volt), "\u{2212}3.24 V");
        assert_eq!(format_engineering(4700.0, Unit::Ohm), "4.7 k\u{2126}");
        assert_eq!(format_engineering(100e-9, Unit::Farad), "100 nF");
        assert_eq!(format_engineering(12.4e-6, Unit::Second), "12.4 \u{00B5}s");
        assert_eq!(format_engineering(f64::NAN, Unit::Volt), "NaN");

        for exp in -12..=9 {
            for &mant in &[1.0, 2.2, 4.7, 8.2] {
                let v = mant * 10_f64.powi(exp);
                let s = format_engineering(v, Unit::Ohm);
                let back = parse_engineering_value(&s).unwrap().value;
                let rel = (back - v).abs() / v;
                assert!(rel < 1e-3, "roundtrip failed for {v} -> `{s}` -> {back}");
            }
        }
    }

    #[test]
    fn e_series_snap_and_step_across_decade_boundaries() {
        assert!((ESeries::E24.snap(4820.0) - 4700.0).abs() < 1e-6);
        assert!((ESeries::E24.step(10_000.0, 1) - 11_000.0).abs() < 1e-6);
        assert!((ESeries::E24.step(9100.0, 1) - 10_000.0).abs() < 1e-6);
        assert!((ESeries::E24.step(10_000.0, -1) - 9100.0).abs() < 1e-6);
        assert!((ESeries::step_decade(4700.0, 1) - 47_000.0).abs() < 1e-6);
        let snapped96 = ESeries::E96.snap(10_150.0);
        assert!((snapped96 - 10_200.0).abs() < 1e-6);
    }

    #[test]
    fn part_values_read_like_a_schematic() {
        for (value, text) in [
            (4700.0, "4.7k"),
            (1e4, "10k"),
            (999.999_999, "1k"),
            (2.2e6, "2.2Meg"),
            (18e-12, "18p"),
            (1e-7, "100n"),
            (0.05, "50m"),
            (0.0, "0"),
            (3.0, "3"),
        ] {
            assert_eq!(part_value_text(value), text);
        }
    }

    #[test]
    fn standard_values_can_be_rounded_up() {
        assert!((ESeries::E24.at_least(1010.0) - 1100.0).abs() < 1e-6);
        assert!((ESeries::E24.at_least(1000.0) - 1000.0).abs() < 1e-6);
        assert!((ESeries::E24.at_least(9500.0) - 10_000.0).abs() < 1e-6);
    }
}
