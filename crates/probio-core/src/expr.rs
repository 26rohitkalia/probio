//! Unit-aware waveform expression evaluator (`V(a) - V(b)`, `V(x) * I(x)`, `d/dt`, `integ`,
//! `abs`, `db20`, `sqrt`) enforcing physical dimensional integrity (`V + A` is rejected!).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::Unit;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ExprError {
    #[error("syntax error in expression: {0}")]
    Syntax(String),
    #[error("unknown signal `{0}`")]
    UnknownSignal(String),
    #[error("incompatible units: cannot {op} {lhs:?} and {rhs:?}")]
    UnitMismatch {
        op: &'static str,
        lhs: Unit,
        rhs: Unit,
    },
    #[error("division by zero")]
    DivisionByZero,
}

/// Evaluated waveform trace paired with its derived physical unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvaluatedTrace {
    pub unit: Unit,
    pub values: Vec<f64>,
}

/// Signal lookup map passed to `evaluate_expression`.
#[derive(Debug, Clone, Default)]
pub struct SignalEnv {
    pub x: Vec<f64>,
    pub signals: HashMap<String, (Unit, Vec<f64>)>,
}

impl SignalEnv {
    pub fn insert(&mut self, name: impl Into<String>, unit: Unit, values: Vec<f64>) {
        self.signals
            .insert(name.into().to_ascii_lowercase(), (unit, values));
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&(Unit, Vec<f64>)> {
        self.signals.get(&name.to_ascii_lowercase())
    }
}

/// Evaluate a unit-aware waveform expression against `env`.
pub fn evaluate_expression(expr: &str, env: &SignalEnv) -> Result<EvaluatedTrace, ExprError> {
    let mut p = ExprParser {
        src: expr.trim(),
        pos: 0,
        env,
    };
    let res = p.parse_add_sub()?;
    p.skip_ws();
    if p.pos < p.src.len() {
        return Err(ExprError::Syntax(format!(
            "unexpected trailing `{}`",
            &p.src[p.pos..]
        )));
    }
    Ok(res)
}

fn combine_units_mul(a: Unit, b: Unit) -> Unit {
    match (a, b) {
        (Unit::Dimensionless, u) | (u, Unit::Dimensionless) => u,
        (Unit::Volt, Unit::Ampere) | (Unit::Ampere, Unit::Volt) => Unit::Watt,
        (Unit::Ampere, Unit::Ohm) | (Unit::Ohm, Unit::Ampere) => Unit::Volt,
        (Unit::Watt, Unit::Second) | (Unit::Second, Unit::Watt) => Unit::Joule,
        _ => Unit::Dimensionless,
    }
}

fn combine_units_div(a: Unit, b: Unit) -> Unit {
    match (a, b) {
        (u, Unit::Dimensionless) => u,
        (x, y) if x == y => Unit::Dimensionless,
        (Unit::Volt, Unit::Ampere) => Unit::Ohm,
        (Unit::Volt, Unit::Ohm) | (Unit::Watt, Unit::Volt) => Unit::Ampere,
        (Unit::Watt, Unit::Ampere) => Unit::Volt,
        _ => Unit::Dimensionless,
    }
}

struct ExprParser<'a> {
    src: &'a str,
    pos: usize,
    env: &'a SignalEnv,
}

impl ExprParser<'_> {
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

    fn parse_add_sub(&mut self) -> Result<EvaluatedTrace, ExprError> {
        let mut lhs = self.parse_mul_div()?;
        while let Some(op) = self.peek() {
            if op == b'+' || op == b'-' {
                self.pos += 1;
                let rhs = self.parse_mul_div()?;
                let unit = match (lhs.unit, rhs.unit) {
                    (u, Unit::Dimensionless) | (Unit::Dimensionless, u) => u,
                    (a, b) if a == b => a,
                    (a, b) => {
                        return Err(ExprError::UnitMismatch {
                            op: if op == b'+' { "add" } else { "subtract" },
                            lhs: a,
                            rhs: b,
                        });
                    }
                };
                let n = lhs.values.len().min(rhs.values.len());
                let vals = (0..n)
                    .map(|i| {
                        if op == b'+' {
                            lhs.values[i] + rhs.values[i]
                        } else {
                            lhs.values[i] - rhs.values[i]
                        }
                    })
                    .collect();
                lhs = EvaluatedTrace { unit, values: vals };
            } else {
                break;
            }
        }
        Ok(lhs)
    }

    fn parse_mul_div(&mut self) -> Result<EvaluatedTrace, ExprError> {
        let mut lhs = self.parse_unary()?;
        while let Some(op) = self.peek() {
            if op == b'*' || op == b'/' {
                self.pos += 1;
                let rhs = self.parse_unary()?;
                let n = lhs.values.len().min(rhs.values.len());
                if op == b'*' {
                    let unit = combine_units_mul(lhs.unit, rhs.unit);
                    let vals = (0..n).map(|i| lhs.values[i] * rhs.values[i]).collect();
                    lhs = EvaluatedTrace { unit, values: vals };
                } else {
                    let unit = combine_units_div(lhs.unit, rhs.unit);
                    let vals = (0..n)
                        .map(|i| {
                            if rhs.values[i].abs() < 1e-30 {
                                f64::NAN
                            } else {
                                lhs.values[i] / rhs.values[i]
                            }
                        })
                        .collect();
                    lhs = EvaluatedTrace { unit, values: vals };
                }
            } else {
                break;
            }
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<EvaluatedTrace, ExprError> {
        match self.peek() {
            Some(b'+') => {
                self.pos += 1;
                self.parse_unary()
            }
            Some(b'-') => {
                self.pos += 1;
                let mut inner = self.parse_unary()?;
                for v in &mut inner.values {
                    *v = -*v;
                }
                Ok(inner)
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<EvaluatedTrace, ExprError> {
        if self.peek() == Some(b'(') {
            self.pos += 1;
            let inner = self.parse_add_sub()?;
            if self.peek() != Some(b')') {
                return Err(ExprError::Syntax("unclosed `(`".to_string()));
            }
            self.pos += 1;
            return Ok(inner);
        }

        self.skip_ws();
        let start = self.pos;
        let bytes = self.src.as_bytes();

        // Numeric scalar constant
        if bytes
            .get(start)
            .is_some_and(|b| b.is_ascii_digit() || *b == b'.')
        {
            while self.pos < bytes.len()
                && (bytes[self.pos].is_ascii_alphanumeric()
                    || bytes[self.pos] == b'.'
                    || ((bytes[self.pos] == b'-' || bytes[self.pos] == b'+')
                        && self.pos > start
                        && matches!(bytes[self.pos - 1], b'e' | b'E')))
            {
                self.pos += 1;
            }
            let tok = &self.src[start..self.pos];
            let parsed = crate::value::parse_engineering_value(tok)
                .map_err(|_| ExprError::Syntax(tok.to_string()))?;
            let n = self.env.x.len().max(1);
            return Ok(EvaluatedTrace {
                unit: parsed.unit.unwrap_or(Unit::Dimensionless),
                values: vec![parsed.value; n],
            });
        }

        // Identifier / function call like `V(/vout)`, `I(R1)`, `abs(...)`, `db20(...)`, `deriv(...)`, `integ(...)`
        while self.pos < bytes.len()
            && (bytes[self.pos].is_ascii_alphanumeric() || matches!(bytes[self.pos], b'_' | b'/'))
        {
            self.pos += 1;
        }
        let ident = &self.src[start..self.pos];
        if ident.is_empty() {
            return Err(ExprError::Syntax(format!(
                "expected expression at `{}`",
                &self.src[start..]
            )));
        }

        if self.peek() == Some(b'(') {
            let lower = ident.to_ascii_lowercase();
            // SPICE probe token `v(...)`, `v(a, b)`, `i(...)`, `p(...)`, `tj(...)`
            if matches!(lower.as_str(), "v" | "i" | "p" | "tj") {
                let open = self.pos;
                self.pos += 1;
                let mut depth = 1_usize;
                while self.pos < bytes.len() && depth > 0 {
                    if bytes[self.pos] == b'(' {
                        depth += 1;
                    } else if bytes[self.pos] == b')' {
                        depth -= 1;
                    }
                    self.pos += 1;
                }
                let inner_raw = &self.src[open + 1..self.pos.saturating_sub(1)];
                if lower == "v" {
                    if let Some((a_raw, b_raw)) = inner_raw.split_once(',') {
                        let a = a_raw.trim();
                        let b = b_raw.trim();
                        let lookup_v = |node: &str| -> Result<Vec<f64>, ExprError> {
                            if node == "0" || node.eq_ignore_ascii_case("gnd") {
                                return Ok(vec![0.0; self.env.x.len().max(1)]);
                            }
                            self.env
                                .get(&format!("v({node})"))
                                .or_else(|| self.env.get(node))
                                .map(|(_, vals)| vals.clone())
                                .ok_or_else(|| ExprError::UnknownSignal(format!("v({node})")))
                        };
                        let va = lookup_v(a)?;
                        let vb = lookup_v(b)?;
                        let n = va.len().min(vb.len());
                        return Ok(EvaluatedTrace {
                            unit: Unit::Volt,
                            values: (0..n).map(|k| va[k] - vb[k]).collect(),
                        });
                    }
                }
                let full_sig = format!("{ident}{}", &self.src[open..self.pos]);
                if let Some((u, vals)) = self.env.get(&full_sig) {
                    return Ok(EvaluatedTrace {
                        unit: *u,
                        values: vals.clone(),
                    });
                }
                return Err(ExprError::UnknownSignal(full_sig));
            }

            // Built-in unary waveform functions
            self.pos += 1;
            let arg = self.parse_add_sub()?;
            if self.peek() != Some(b')') {
                return Err(ExprError::Syntax(format!("unclosed `{ident}(`")));
            }
            self.pos += 1;
            return Ok(match lower.as_str() {
                "abs" => EvaluatedTrace {
                    unit: arg.unit,
                    values: arg.values.into_iter().map(f64::abs).collect(),
                },
                "sqrt" => EvaluatedTrace {
                    unit: Unit::Dimensionless,
                    values: arg
                        .values
                        .into_iter()
                        .map(|v| if v >= 0.0 { v.sqrt() } else { f64::NAN })
                        .collect(),
                },
                "db20" => EvaluatedTrace {
                    unit: Unit::Decibel,
                    values: arg
                        .values
                        .into_iter()
                        .map(|v| {
                            let m = v.abs();
                            if m > 1e-15 {
                                20.0 * m.log10()
                            } else {
                                -300.0
                            }
                        })
                        .collect(),
                },
                "deriv" | "ddt" => {
                    let n = arg.values.len().min(self.env.x.len());
                    let mut out = vec![0.0; n];
                    for i in 1..n {
                        let dt = self.env.x[i] - self.env.x[i - 1];
                        out[i] = if dt.abs() > 1e-30 {
                            (arg.values[i] - arg.values[i - 1]) / dt
                        } else {
                            0.0
                        };
                    }
                    if n > 1 {
                        out[0] = out[1];
                    }
                    EvaluatedTrace {
                        unit: Unit::Dimensionless,
                        values: out,
                    }
                }
                "integ" => {
                    let n = arg.values.len().min(self.env.x.len());
                    let mut out = vec![0.0; n];
                    let mut acc = 0.0;
                    for i in 1..n {
                        let dt = self.env.x[i] - self.env.x[i - 1];
                        acc += 0.5 * (arg.values[i - 1] + arg.values[i]) * dt;
                        out[i] = acc;
                    }
                    let unit = if arg.unit == Unit::Watt {
                        Unit::Joule
                    } else {
                        Unit::Dimensionless
                    };
                    EvaluatedTrace { unit, values: out }
                }
                _ => return Err(ExprError::Syntax(format!("unknown function `{ident}`"))),
            });
        }

        // Bare signal lookup
        if let Some((u, vals)) = self.env.get(ident) {
            Ok(EvaluatedTrace {
                unit: *u,
                values: vals.clone(),
            })
        } else {
            Err(ExprError::UnknownSignal(ident.to_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_unit_aware_math_and_rejects_v_plus_a() {
        let mut env = SignalEnv {
            x: vec![0.0, 1e-3, 2e-3],
            signals: HashMap::new(),
        };
        env.insert("v(/in)", Unit::Volt, vec![5.0, 5.0, 5.0]);
        env.insert("v(/out)", Unit::Volt, vec![0.0, 2.5, 5.0]);
        env.insert("i(r1)", Unit::Ampere, vec![0.005, 0.0025, 0.0]);

        let p = evaluate_expression("(V(/in) - V(/out)) * I(R1)", &env).unwrap();
        assert_eq!(p.unit, Unit::Watt);
        assert!((p.values[0] - 0.025).abs() < 1e-12);
        assert!((p.values[1] - 0.00625).abs() < 1e-12);

        let energy = evaluate_expression("integ((V(/in) - V(/out)) * I(R1))", &env).unwrap();
        assert_eq!(energy.unit, Unit::Joule);
        assert!(energy.values[2] > 0.0);

        let err = evaluate_expression("V(/in) + I(R1)", &env);
        assert!(matches!(err, Err(ExprError::UnitMismatch { .. })));
    }
}
