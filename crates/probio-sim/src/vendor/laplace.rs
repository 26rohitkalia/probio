//! Transfer functions of `LAPLACE` sources as the two polynomials that ngspice takes.

use super::expr::{Expr, Op, Place, Scope};

/// Coefficients as text, the constant first. `None` is a zero.
type Polynomial = Vec<Option<String>>;

const HIGHEST: usize = 24;

pub struct Transfer {
    /// The highest power first, as ngspice wants them.
    pub above: Vec<String>,
    pub below: Vec<String>,
}

/// Read a function of `s` as a ratio of polynomials.
///
/// # Errors
/// What keeps it from being one.
pub fn transfer(expr: &Expr, scope: &mut Scope<'_>) -> Result<Transfer, String> {
    let (above, below) = ratio(expr, scope)?;
    let cut = |mut p: Polynomial| {
        while p.len() > 1 && p.last().is_some_and(Option::is_none) {
            p.pop();
        }
        p
    };
    let (above, below) = (cut(above), cut(below));
    if above.len() > below.len() {
        return Err("it grows with frequency without end".to_string());
    }
    let falling = |p: Polynomial| -> Vec<String> {
        p.into_iter()
            .rev()
            .map(|c| c.unwrap_or_else(|| "0".to_string()))
            .collect()
    };
    Ok(Transfer {
        above: falling(above),
        below: falling(below),
    })
}

fn one() -> Polynomial {
    vec![Some("1".to_string())]
}

fn has_s(expr: &Expr) -> bool {
    match expr {
        Expr::Number(_) | Expr::Probe(..) => false,
        Expr::Name(n) => n.eq_ignore_ascii_case("s"),
        Expr::Call(_, args) => args.iter().any(has_s),
        Expr::Negative(a) | Expr::Not(a) => has_s(a),
        Expr::Binary(_, a, b) => has_s(a) || has_s(b),
    }
}

fn ratio(expr: &Expr, scope: &mut Scope<'_>) -> Result<(Polynomial, Polynomial), String> {
    if !has_s(expr) {
        return Ok((vec![Some(expr.write(Place::Parameter, scope)?)], one()));
    }
    match expr {
        Expr::Name(_) => Ok((vec![None, Some("1".to_string())], one())),
        Expr::Negative(a) => {
            let (p, q) = ratio(a, scope)?;
            Ok((product(&p, &[Some("(-1)".to_string())])?, q))
        }
        Expr::Binary(op, a, b) => {
            if *op == Op::Power {
                let power = b
                    .constant()
                    .filter(|v| v.fract() == 0.0 && (0.0..=20.0).contains(v))
                    .ok_or("a power of `s` that is not a whole number")?;
                let (p, q) = ratio(a, scope)?;
                let (mut above, mut below) = (one(), one());
                let mut left = power;
                while left > 0.0 {
                    above = product(&above, &p)?;
                    below = product(&below, &q)?;
                    left -= 1.0;
                }
                return Ok((above, below));
            }
            let ((p1, q1), (p2, q2)) = (ratio(a, scope)?, ratio(b, scope)?);
            match op {
                Op::Times => Ok((product(&p1, &p2)?, product(&q1, &q2)?)),
                Op::Over => Ok((product(&p1, &q2)?, product(&q1, &p2)?)),
                Op::Plus | Op::Minus => {
                    let sign = if *op == Op::Plus { "+" } else { "-" };
                    if q1 == q2 {
                        return Ok((sum(&p1, &p2, sign), q1));
                    }
                    Ok((
                        sum(&product(&p1, &q2)?, &product(&p2, &q1)?, sign),
                        product(&q1, &q2)?,
                    ))
                }
                _ => Err("it is no ratio of polynomials in `s`".to_string()),
            }
        }
        _ => Err("it is no ratio of polynomials in `s`".to_string()),
    }
}

fn sum(a: &[Option<String>], b: &[Option<String>], sign: &str) -> Polynomial {
    (0..a.len().max(b.len()))
        .map(|i| {
            let (x, y) = (a.get(i).cloned().flatten(), b.get(i).cloned().flatten());
            match (x, y) {
                (Some(x), Some(y)) => Some(format!("({x}{sign}{y})")),
                (None, Some(y)) if sign == "-" => Some(format!("(-{y})")),
                (x, y) => x.or(y),
            }
        })
        .collect()
}

fn product(a: &[Option<String>], b: &[Option<String>]) -> Result<Polynomial, String> {
    if a.len() + b.len() > HIGHEST {
        return Err("its order is too high".to_string());
    }
    let mut out: Polynomial = vec![None; a.len() + b.len() - 1];
    for (i, x) in a.iter().enumerate() {
        for (j, y) in b.iter().enumerate() {
            if let (Some(x), Some(y)) = (x, y) {
                let term = match (x.as_str(), y.as_str()) {
                    ("1", other) | (other, "1") => other.to_string(),
                    _ => format!("{x}*{y}"),
                };
                out[i + j] = Some(match out[i + j].take() {
                    Some(before) => format!("({before}+{term})"),
                    None => term,
                });
            }
        }
    }
    Ok(out)
}
