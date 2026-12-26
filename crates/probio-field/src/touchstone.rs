//! Touchstone files, versions 1 and 2: networks as measured or as their maker gives them.

use std::f64::consts::LN_10;

use crate::ports::{scattering_of_y, scattering_of_z, Matrix};
use crate::Complex64;

/// More than this is no connector, and would take long to read.
const MOST_PORTS: usize = 32;
const MOST_POINTS: usize = 200_000;

/// A network by its scattering matrix at each frequency, in lines of `ohm`.
#[derive(Debug, Clone, PartialEq)]
pub struct Touchstone {
    pub ports: usize,
    pub ohm: f64,
    /// Rising.
    pub ghz: Vec<f64>,
    pub s: Vec<Matrix>,
}

#[derive(Clone, Copy, PartialEq)]
enum Form {
    Polar,
    Decibel,
    Parts,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Scattering,
    Impedance,
    Admittance,
}

#[derive(Clone, Copy, PartialEq)]
enum Half {
    Full,
    Lower,
    Upper,
}

/// Number of ports by the name of a file: 4 of `cable.s4p`.
#[must_use]
pub fn ports_of(file: &str) -> Option<usize> {
    let end = file.rsplit_once('.')?.1.to_ascii_lowercase();
    let n = end.strip_prefix('s')?.strip_suffix('p')?;
    n.parse().ok().filter(|n| (1..=MOST_PORTS).contains(n))
}

/// What the `#` line says.
struct Options {
    ghz: f64,
    kind: Kind,
    form: Form,
    ohm: f64,
}

fn options(line: &str) -> Result<Options, String> {
    let mut out = Options {
        ghz: 1.0,
        kind: Kind::Scattering,
        form: Form::Polar,
        ohm: 50.0,
    };
    let mut words = line.split_whitespace();
    while let Some(word) = words.next() {
        match word.to_ascii_uppercase().as_str() {
            "HZ" => out.ghz = 1e-9,
            "KHZ" => out.ghz = 1e-6,
            "MHZ" => out.ghz = 1e-3,
            "GHZ" => out.ghz = 1.0,
            "S" => out.kind = Kind::Scattering,
            "Z" => out.kind = Kind::Impedance,
            "Y" => out.kind = Kind::Admittance,
            "G" | "H" => return Err("Hybrid parameters (G, H) are not supported".into()),
            "MA" => out.form = Form::Polar,
            "DB" => out.form = Form::Decibel,
            "RI" => out.form = Form::Parts,
            "R" => {
                let ohm = words.next().and_then(|w| w.parse::<f64>().ok());
                out.ohm = ohm
                    .filter(|r| r.is_finite() && *r > 0.0)
                    .ok_or("The reference resistance is not a positive number")?;
            }
            _ => {
                return Err(format!(
                    "The option line has the unknown word “{}”",
                    brief(word)
                ))
            }
        }
    }
    Ok(out)
}

fn brief(text: &str) -> String {
    text.chars().take(24).collect()
}

/// `[Keyword] rest` of version 2, in lower case.
fn keyword(line: &str) -> Option<(String, &str)> {
    let (name, rest) = line.strip_prefix('[')?.split_once(']')?;
    Some((name.trim().to_ascii_lowercase(), rest.trim()))
}

/// Everything of a file that stands before and beside its numbers.
#[derive(Default)]
struct Header {
    ports: Option<usize>,
    points: Option<usize>,
    reference: Vec<f64>,
    is_version_2: bool,
    /// Two ports in the order 11, 12, 21, 22.
    is_row_by_row: bool,
    half: Option<Half>,
}

impl Touchstone {
    /// `ports` is what the name of the file says. An error is for the user to read.
    ///
    /// # Errors
    /// If the file is damaged, or holds something that is not supported.
    #[allow(clippy::too_many_lines)]
    pub fn read(text: &str, ports: Option<usize>) -> Result<Self, String> {
        let mut head = Header {
            ports,
            ..Header::default()
        };
        let mut set: Option<Options> = None;
        // Numbers of each line, because noise data can only be told by where lines begin.
        let mut lines: Vec<(usize, Vec<f64>)> = Vec::new();
        let mut wants_reference = false;
        for (at, line) in text.lines().enumerate() {
            let line = line.split('!').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            if let Some(rest) = line.strip_prefix('#') {
                // Only the first one counts.
                if set.is_none() {
                    set = Some(options(rest)?);
                }
                continue;
            }
            let mut rest = line;
            if let Some((name, value)) = keyword(line) {
                rest = "";
                let count = || {
                    let n = value.parse::<usize>().ok().filter(|n| *n > 0);
                    n.ok_or_else(|| format!("Line {}: [{name}] has no valid number", at + 1))
                };
                wants_reference = false;
                match name.as_str() {
                    "version" => head.is_version_2 = true,
                    "number of ports" => head.ports = Some(count()?),
                    "number of frequencies" => head.points = Some(count()?),
                    "two-port data order" => head.is_row_by_row = value == "12_21",
                    "matrix format" => {
                        head.half = Some(match value.to_ascii_lowercase().as_str() {
                            "full" => Half::Full,
                            "lower" => Half::Lower,
                            "upper" => Half::Upper,
                            _ => return Err(format!("Line {}: unknown matrix format", at + 1)),
                        });
                    }
                    "reference" => {
                        wants_reference = true;
                        rest = value;
                    }
                    "mixed-mode order" => {
                        return Err(
                            "Mixed-mode data is not supported. Export single-ended S-parameters"
                                .into(),
                        )
                    }
                    "noise data" | "end" => break,
                    // Information, and what it is about.
                    _ => {}
                }
            }
            if rest.is_empty() {
                continue;
            }
            let numbers: Option<Vec<f64>> = rest
                .split_whitespace()
                .map(|w| w.parse::<f64>().ok().filter(|v| v.is_finite()))
                .collect();
            let numbers = numbers.ok_or_else(|| {
                format!(
                    "Line {}: “{}” is not a list of numbers",
                    at + 1,
                    brief(rest)
                )
            })?;
            if wants_reference {
                head.reference.extend(numbers);
            } else {
                lines.push((at + 1, numbers));
            }
        }
        let set = set.map_or_else(|| options(""), Ok)?;
        let ports = head.ports.ok_or(
            "The number of ports is unknown. Name the file by it, such as cable.s4p for four",
        )?;
        if !(1..=MOST_PORTS).contains(&ports) {
            return Err(format!(
                "{ports} ports are not supported, {MOST_PORTS} at most"
            ));
        }
        let half = head.half.unwrap_or(Half::Full);
        let pairs = match half {
            Half::Full => ports * ports,
            _ => ports * (ports + 1) / 2,
        };
        let each = 1 + 2 * pairs;
        let mut ghz: Vec<f64> = Vec::new();
        let mut raw: Vec<Vec<f64>> = Vec::new();
        let mut open: Vec<f64> = Vec::new();
        for (at, numbers) in lines {
            if open.is_empty() {
                // Noise of a two-port follows without a word, and begins at a lower frequency again.
                let falls = ghz.last().is_some_and(|g| numbers[0] * set.ghz <= *g);
                if falls && ports == 2 && !head.is_version_2 && numbers.len() == 5 {
                    break;
                }
                if falls || numbers[0] < 0.0 {
                    return Err(format!("Line {at}: the frequency does not rise"));
                }
                ghz.push(numbers[0] * set.ghz);
            }
            open.extend(numbers);
            if open.len() > each {
                return Err(format!(
                    "Line {at}: {} numbers for one frequency, where {ports} ports have {each}",
                    open.len()
                ));
            }
            if open.len() == each {
                raw.push(std::mem::take(&mut open));
            }
            if raw.len() > MOST_POINTS {
                return Err(format!("More than {MOST_POINTS} frequencies"));
            }
        }
        if !open.is_empty() {
            return Err(format!(
                "The file ends within the data of {} GHz",
                ghz.last().copied().unwrap_or_default()
            ));
        }
        if raw.len() < 2 {
            return Err("There is no data for two or more frequencies".into());
        }
        if head.points.is_some_and(|n| n != raw.len()) {
            return Err(format!(
                "{} frequencies are announced and {} are there",
                head.points.unwrap_or_default(),
                raw.len()
            ));
        }
        let ohm = match head.reference.as_slice() {
            [] => set.ohm,
            [first, rest @ ..] => {
                if rest.len() + 1 != ports || *first <= 0.0 {
                    return Err("[Reference] needs one positive resistance for each port".into());
                }
                if rest.iter().any(|r| (r - first).abs() > 1e-6 * first) {
                    return Err(
                        "Ports with different reference resistances are not supported".into(),
                    );
                }
                *first
            }
        };
        let is_by_column = ports == 2 && !head.is_row_by_row;
        let s = raw
            .iter()
            .map(|row| matrix(&row[1..], ports, half, is_by_column, set.form))
            .map(|m| normal(m, set.kind, ohm, head.is_version_2))
            .collect::<Option<Vec<Matrix>>>()
            .ok_or("The impedances or admittances have no scattering matrix")?;
        Ok(Self { ports, ohm, ghz, s })
    }
}

fn matrix(row: &[f64], n: usize, half: Half, is_by_column: bool, form: Form) -> Matrix {
    let value = |k: usize| {
        let (a, b) = (row[2 * k], row[2 * k + 1]);
        match form {
            Form::Parts => Complex64::new(a, b),
            Form::Polar => Complex64::from_polar(a, b.to_radians()),
            Form::Decibel => Complex64::from_polar((a / 20.0 * LN_10).exp(), b.to_radians()),
        }
    };
    let mut out = Matrix::zero(n);
    let mut k = 0;
    for i in 0..n {
        let across = match half {
            Half::Full => 0..n,
            Half::Lower => 0..i + 1,
            Half::Upper => i..n,
        };
        for j in across {
            let v = value(k);
            k += 1;
            if half == Half::Full {
                out[if is_by_column { (j, i) } else { (i, j) }] = v;
            } else {
                out[(i, j)] = v;
                out[(j, i)] = v;
            }
        }
    }
    out
}

/// Version 1 gives impedances and admittances as shares of the reference.
fn normal(m: Matrix, kind: Kind, ohm: f64, is_version_2: bool) -> Option<Matrix> {
    let by = if is_version_2 { ohm } else { 1.0 };
    match kind {
        Kind::Scattering => Some(m),
        Kind::Impedance => scattering_of_z(&m, by),
        Kind::Admittance => scattering_of_y(&m, by),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: Complex64, re: f64, im: f64) -> bool {
        (a - Complex64::new(re, im)).norm() < 1e-9
    }

    #[test]
    fn two_ports_of_version_1_go_down_the_columns_and_end_before_the_noise() {
        let text = "! a filter\n# MHz S RI R 75 ! old\n100 .1 0 .9 .2 .3 .4 .5 .6\n200 .1 0 .9 0 .3 0 .5 0\n50 1 .3 20 .4\n";
        let t = Touchstone::read(text, ports_of("x.S2P")).unwrap();
        assert!(t.ports == 2 && t.ghz == [0.1, 0.2] && (t.ohm - 75.0).abs() < 1e-9);
        assert!(near(t.s[0][(1, 0)], 0.9, 0.2) && near(t.s[0][(0, 1)], 0.3, 0.4));
    }

    #[test]
    fn four_ports_take_four_lines_and_other_forms_are_read() {
        let row = "0.5 90 -6.0205999 180 0 0 0 0";
        let row = &row.replace("0.5 90", "-20 90");
        let point = |f: f64| format!("{f} {row}\n{row}\n{row}\n{row}\n");
        let text = format!("# GHz S DB R 50\n{}{}", point(1.0), point(2.0));
        let t = Touchstone::read(&text, Some(4)).unwrap();
        assert!(near(t.s[1][(2, 0)], 0.0, 0.1));
        assert!((t.s[1][(3, 1)].re + 0.5).abs() < 1e-6);
    }

    #[test]
    fn version_2_says_its_ports_its_order_and_its_half() {
        let text = "[Version] 2.0\n# Hz S RI\n[Number of Ports] 2\n[Two-Port Data Order] 12_21\n[Number of Frequencies] 2\n[Reference]\n100 100\n[Matrix Format] Lower\n[Network Data]\n1e9 .1 0\n .2 0 .3 0\n2e9 .1 0 .2 0 .3 0\n[End]\nnonsense";
        let t = Touchstone::read(text, None).unwrap();
        assert!((t.ohm - 100.0).abs() < 1e-9 && near(t.s[0][(0, 1)], 0.2, 0.0));
        // An impedance of 25 Ω in version 1 is a half of 50.
        let z = Touchstone::read("# GHz Z RI R 50\n1 0.5 0\n2 1 0", Some(1)).unwrap();
        assert!(near(z.s[0][(0, 0)], -1.0 / 3.0, 0.0) && near(z.s[1][(0, 0)], 0.0, 0.0));
    }

    #[test]
    fn damaged_files_are_refused_with_the_place() {
        let bad = [
            (
                "# GHz S RI R 50\n1 0 0 0 0 0 0 0 0\n2 0 0 0",
                2,
                "ends within",
            ),
            ("# GHz S RI R 50\n1 0 0\n0.5 0 0", 1, "Line 3"),
            ("# GHz S RI R 50\n1 0 x\n2 0 0", 1, "Line 2"),
            ("# GHz S RI R 50\n1 0 0 0\n2 0 0", 1, "4 numbers"),
            ("# GHz S RI R 50\n1 0 nan\n2 0 0", 1, "Line 2"),
            ("# GHz S RI R -5\n1 0 0\n2 0 0", 1, "reference"),
            ("# GHz Q RI R 50\n1 0 0\n2 0 0", 1, "unknown word"),
            ("# GHz H RI R 50\n1 0 0\n2 0 0", 1, "Hybrid"),
            ("", 2, "no data"),
            (
                "[Version] 2.0\n[Number of Ports] 1\n[Number of Frequencies] 3\n1 0 0\n2 0 0",
                1,
                "announced",
            ),
            ("[Number of Ports] 0", 1, "valid number"),
            ("[Mixed-Mode Order] D1,2", 4, "Mixed-mode"),
        ];
        for (text, ports, says) in bad {
            let found = Touchstone::read(text, Some(ports)).unwrap_err();
            assert!(found.contains(says), "{found}");
        }
        assert!(Touchstone::read("1 0 0\n2 0 0", None).is_err());
        assert!(ports_of("a.s0p").is_none() && ports_of("a.sp").is_none());
        assert!(ports_of("a.s99999999p").is_none() && ports_of("a.csv").is_none());
    }
}
