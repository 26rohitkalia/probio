//! A sheet saved as a KiCad design block, to place in other projects, with its limits written on it.
//!
//! KiCad keeps a block in `<library>.kicad_blocks/<name>.kicad_block/`, as `<name>.kicad_sch` and
//! a `<name>.json` that describes it. The limits are a text on the sheet, because that is all that
//! comes along both when a block is placed as a sheet and when its parts are placed on one.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::pcb_and_config::SpecAssertion;
use crate::schematic::SchematicDocument;
use crate::sexpr::{escape_sexpr_string, parse_sexpr, SexP};

const HEADING: &str = "Probio limits:";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BlockError {
    #[error("{0}")]
    CantSave(String),
    #[error("There is already a block called {0} in this library")]
    Exists(String),
}

/// A folder of blocks that KiCad knows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BlockLibrary {
    pub name: String,
    pub folder: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SavedBlock {
    pub folder: PathBuf,
    /// Limits that are written on it.
    pub limits: usize,
    /// Names of limits about this sheet that could not go along, as they depend on something that
    /// has another name in the next project.
    pub left_behind: Vec<String>,
}

// ---------------------------------------------------------------------------------------------
// Limits as text
// ---------------------------------------------------------------------------------------------

/// Limits in a text on a sheet, or none if it is about something else.
#[must_use]
pub fn limits_in_text(text: &str) -> Vec<SpecAssertion> {
    let mut lines = text.lines().map(str::trim);
    if lines.next() != Some(HEADING) {
        return Vec::new();
    }
    lines.filter_map(limit_in_line).collect()
}

/// `vpp(V(OUT)) max 50 mV during tran: Ripple`
fn limit_in_line(line: &str) -> Option<SpecAssertion> {
    let (rule, name) = line.split_once(": ").unwrap_or((line, ""));
    let mut words = rule.split_whitespace().peekable();
    let mut expression = Vec::new();
    while let Some(word) = words.next_if(|w| *w != "min" && *w != "max") {
        expression.push(word);
    }
    let mut limit = SpecAssertion {
        name: name.trim().to_string(),
        expression: expression.join(" "),
        min: None,
        max: None,
        unit: None,
        analysis: None,
    };
    while let Some(word) = words.next() {
        match word {
            "min" => limit.min = Some(words.next()?.parse().ok()?),
            "max" => limit.max = Some(words.next()?.parse().ok()?),
            "during" => limit.analysis = Some(words.next()?.to_string()),
            unit => limit.unit = Some(unit.to_string()),
        }
    }
    if limit.name.is_empty() {
        limit.name.clone_from(&limit.expression);
    }
    let is_limit = !limit.expression.is_empty() && (limit.min.is_some() || limit.max.is_some());
    is_limit.then_some(limit)
}

fn limits_as_text(limits: &[SpecAssertion]) -> String {
    let mut lines = vec![HEADING.to_string()];
    for l in limits {
        let mut line = vec![l.expression.clone()];
        let unit = l.unit.as_deref().map(str::trim).filter(|u| !u.is_empty());
        for (word, value) in [("min", l.min), ("max", l.max)] {
            if let Some(v) = value {
                line.push(format!("{word} {v}"));
                line.extend(unit.map(String::from));
            }
        }
        if let Some(analysis) = &l.analysis {
            line.push(format!("during {analysis}"));
        }
        let name = l.name.split_whitespace().collect::<Vec<_>>().join(" ");
        lines.push(format!("{}: {name}", line.join(" ")));
    }
    lines.join("\n")
}

/// What an expression is about, with other names for its nets.
enum Renamed {
    To(String),
    /// It names a net that has no name to go by.
    No,
}

/// Every net in the `V(…)` of an expression, renamed. Currents and powers name parts, which get
/// other numbers in another project.
fn rename_nets(expression: &str, name: &dyn Fn(&str) -> Option<String>) -> Renamed {
    let mut out = String::new();
    let mut rest = expression;
    while let Some(open) = rest.find('(') {
        let (head, tail) = rest.split_at(open);
        let word = head
            .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
            .next()
            .unwrap_or("");
        out.push_str(head);
        out.push('(');
        rest = &tail[1..];
        if word.eq_ignore_ascii_case("i") || word.eq_ignore_ascii_case("p") {
            return Renamed::No;
        }
        if word.eq_ignore_ascii_case("v") {
            let Some(close) = rest.find(')') else {
                return Renamed::No;
            };
            for (i, net) in rest[..close].split(',').enumerate() {
                let Some(new) = name(net.trim()) else {
                    return Renamed::No;
                };
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&new);
            }
            rest = &rest[close..];
        }
    }
    out.push_str(rest);
    Renamed::To(out)
}

// ---------------------------------------------------------------------------------------------
// Between the names on one sheet and the names in the project
// ---------------------------------------------------------------------------------------------

struct Sheet<'a> {
    doc: &'a SchematicDocument,
    /// `(name on the sheet, index of the net)`, labels first and then power symbols.
    names: Vec<(&'a str, usize)>,
    path: &'a str,
}

impl<'a> Sheet<'a> {
    fn new(doc: &'a SchematicDocument, path: &'a str) -> Self {
        let labels = doc
            .sub_sheets
            .iter()
            .find(|s| s.path == path)
            .map_or(&doc.labels, |s| &s.labels);
        let mut names: Vec<_> = labels
            .iter()
            .filter_map(|l| Some((l.name.as_str(), l.net?.0 as usize)))
            .collect();
        names.extend(
            doc.components
                .iter()
                .filter(|c| on_sheet(&c.sheet_path, path) && c.is_power_symbol())
                .filter_map(|c| {
                    let net = doc.pins.get(c.pins.first()?.0 as usize)?.net?;
                    Some((c.value.as_str(), net.0 as usize))
                }),
        );
        Self { doc, names, path }
    }

    fn is_on(&self, net: &str) -> bool {
        self.doc.pins.iter().any(|p| {
            p.net
                .and_then(|n| self.doc.nets.get(n.0 as usize))
                .is_some_and(|n| n.name.eq_ignore_ascii_case(net))
                && self
                    .doc
                    .components
                    .get(p.component.0 as usize)
                    .is_some_and(|c| on_sheet(&c.sheet_path, self.path))
        })
    }

    fn local(&self, net: &str) -> Option<String> {
        self.names
            .iter()
            .find(|(_, n)| {
                self.doc
                    .nets
                    .get(*n)
                    .is_some_and(|n| n.name.eq_ignore_ascii_case(net))
            })
            .map(|(name, _)| (*name).to_string())
            .filter(|n| !n.contains(['(', ')', ',', ' ', ':']))
    }

    fn global(&self, name: &str) -> Option<String> {
        self.names
            .iter()
            .find(|(n, _)| *n == name)
            .and_then(|(_, n)| self.doc.nets.get(*n))
            .map(|n| n.name.clone())
    }

    fn mentions(&self, expression: &str) -> bool {
        expression
            .split(['(', ')', ',', '+', '*', '/', ' '])
            .chain(expression.split(['(', ')', ',']))
            .filter(|w| !w.is_empty())
            .any(|w| {
                self.is_on(w)
                    || self.doc.components.iter().any(|c| {
                        on_sheet(&c.sheet_path, self.path) && c.reference.eq_ignore_ascii_case(w)
                    })
            })
    }
}

fn on_sheet(component: &str, sheet: &str) -> bool {
    component == sheet || (component.is_empty() && sheet == "/")
}

/// Limits that came with blocks on the sheets of a project and are not among its own yet.
#[must_use]
pub fn limits_on_sheets(doc: &SchematicDocument, own: &[SpecAssertion]) -> Vec<SpecAssertion> {
    let sheets = std::iter::once(("/", "", &doc.limits)).chain(
        doc.sub_sheets
            .iter()
            .map(|s| (s.path.as_str(), s.name.as_str(), &s.limits)),
    );
    let mut found: Vec<SpecAssertion> = Vec::new();
    for (path, sheet_name, limits) in sheets.filter(|(_, _, l)| !l.is_empty()) {
        let sheet = Sheet::new(doc, path);
        for limit in limits {
            let Renamed::To(expression) =
                rename_nets(&limit.expression, &|name| sheet.global(name))
            else {
                continue;
            };
            let mut taken = own.iter().chain(&found);
            if taken.any(|l| l.expression.eq_ignore_ascii_case(&expression)) {
                continue;
            }
            let is_taken = own.iter().chain(&found).any(|l| l.name == limit.name);
            let name = if is_taken && !sheet_name.is_empty() {
                format!("{sheet_name} {}", limit.name)
            } else {
                limit.name.clone()
            };
            found.push(SpecAssertion {
                name,
                expression,
                ..limit.clone()
            });
        }
    }
    found
}

// ---------------------------------------------------------------------------------------------
// Saving
// ---------------------------------------------------------------------------------------------

/// Save the sheet at `path` in the library folder. An existing block is only replaced if asked.
pub fn save_block(
    library: &Path,
    name: &str,
    description: &str,
    doc: &SchematicDocument,
    path: &str,
    limits: &[SpecAssertion],
    replace: bool,
) -> Result<SavedBlock, BlockError> {
    let fail = |what: &str| BlockError::CantSave(what.to_string());
    let name = name.trim();
    if name.is_empty()
        || name.starts_with('.')
        || name.contains(['/', '\\', ':', '"', '*', '?', '<', '>', '|'])
    {
        return Err(fail(
            "The name can't be empty, start with a dot or contain / \\ : \" * ? < > |",
        ));
    }
    let boxes = doc
        .sub_sheets
        .iter()
        .find(|s| s.path == path)
        .map_or(&doc.sheet_symbols, |s| &s.sheet_symbols);
    if !boxes.is_empty() {
        return Err(fail(
            "KiCad keeps one sheet in a block, and this one has others inside. Save those instead",
        ));
    }
    let file = &doc
        .sheets
        .iter()
        .find(|s| s.uuid_path == path)
        .ok_or_else(|| fail("This sheet is not in the project any more"))?
        .file_path;
    let source = fs::read_to_string(file)
        .map_err(|e| fail(&format!("{} can't be read: {e}", file.display())))?;

    let sheet = Sheet::new(doc, path);
    let mut kept = Vec::new();
    let mut left_behind = Vec::new();
    for limit in limits.iter().filter(|l| sheet.mentions(&l.expression)) {
        match rename_nets(&limit.expression, &|net| sheet.local(net)) {
            Renamed::To(expression) => kept.push(SpecAssertion {
                expression,
                ..limit.clone()
            }),
            Renamed::No => left_behind.push(limit.name.clone()),
        }
    }

    let text = with_limits(&source, &kept, below(doc, path));
    let folder = library.join(format!("{name}.kicad_block"));
    if folder.exists() && !replace {
        return Err(BlockError::Exists(name.to_string()));
    }
    let info = serde_json::json!({ "description": description.trim(), "keywords": "probio", "fields": {} });
    fs::create_dir_all(&folder)
        .and_then(|()| fs::write(folder.join(format!("{name}.kicad_sch")), text))
        .and_then(|()| fs::write(folder.join(format!("{name}.json")), format!("{info:#}\n")))
        .map_err(|e| fail(&format!("{} can't be written: {e}", folder.display())))?;
    Ok(SavedBlock {
        folder,
        limits: kept.len(),
        left_behind,
    })
}

/// The left edge of what is drawn on a sheet and a line below it, where a text covers nothing.
fn below(doc: &SchematicDocument, path: &str) -> (f64, f64) {
    let (wires, labels) = doc
        .sub_sheets
        .iter()
        .find(|s| s.path == path)
        .map_or((&doc.wires, &doc.labels), |s| (&s.wires, &s.labels));
    let points = doc
        .components
        .iter()
        .filter(|c| on_sheet(&c.sheet_path, path))
        .map(|c| (c.x, c.y))
        .chain(wires.iter().flat_map(|w| [(w.x1, w.y1), (w.x2, w.y2)]))
        .chain(labels.iter().map(|l| (l.x, l.y)));
    let (left, bottom) = points.fold((f64::INFINITY, f64::NEG_INFINITY), |(l, b), (x, y)| {
        (l.min(x), b.max(y))
    });
    if left.is_finite() {
        // On KiCad's 1.27 mm grid.
        let grid = |v: f64| (v / 1.27).round() * 1.27;
        (grid(left), grid(bottom + 10.0))
    } else {
        (25.4, 25.4)
    }
}

/// A schematic with these limits written on it, in place of any that were.
fn with_limits(source: &str, limits: &[SpecAssertion], (x, y): (f64, f64)) -> String {
    let mut text = source.to_string();
    while let Some(span) = limits_text_span(&text) {
        text.replace_range(span, "");
    }
    if let (false, Some(end)) = (limits.is_empty(), text.rfind(')')) {
        let note = escape_sexpr_string(&limits_as_text(limits));
        text.insert_str(
            end,
            &format!(
                "\t(text {note}\n\t\t(at {x:.2} {y:.2} 0)\n\t\t(effects\n\t\t\t(font\n\t\t\t\t(size 1.27 1.27)\n\t\t\t)\n\t\t\t(justify left top)\n\t\t)\n\t)\n"
            ),
        );
    }
    text
}

fn limits_text_span(text: &str) -> Option<std::ops::Range<usize>> {
    let start = text.find(&format!("(text \"{HEADING}"))?;
    let (mut depth, mut quoted, mut escaped) = (0usize, false, false);
    for (i, b) in text.bytes().enumerate().skip(start) {
        match b {
            _ if escaped => escaped = false,
            b'\\' if quoted => escaped = true,
            b'"' => quoted = !quoted,
            b'(' if !quoted => depth += 1,
            b')' if !quoted => {
                depth -= 1;
                if depth == 0 {
                    return Some(start..i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// The libraries KiCad knows
// ---------------------------------------------------------------------------------------------

/// Block libraries in the newest KiCad's own list, given the folder with its settings.
#[must_use]
pub fn block_libraries(settings: &Path) -> Vec<BlockLibrary> {
    let version = |p: &Path| -> Option<(u32, u32)> {
        let (major, minor) = p.file_name()?.to_str()?.split_once('.')?;
        Some((major.parse().ok()?, minor.parse().ok()?))
    };
    let Some(newest) = fs::read_dir(settings).ok().and_then(|dir| {
        dir.filter_map(|e| Some(e.ok()?.path()))
            .filter(|p| p.join("design-block-lib-table").is_file())
            .max_by_key(|p| version(p))
    }) else {
        return Vec::new();
    };
    let Some(table) = fs::read_to_string(newest.join("design-block-lib-table"))
        .ok()
        .and_then(|t| parse_sexpr(&t).ok())
    else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    table
        .children_with_head("lib")
        .filter_map(|lib| {
            let get = |key| {
                lib.find_child(key)
                    .and_then(SexP::as_list)
                    .and_then(|l| l.get(1))
                    .and_then(SexP::as_atom)
            };
            let folder = PathBuf::from(get("uri")?);
            (get("type") == Some("KiCad") && folder.is_dir()).then(|| BlockLibrary {
                name: get("name").unwrap_or_default().to_string(),
                folder,
            })
        })
        .filter(|l| seen.insert(l.folder.clone()))
        .collect()
}

/// Where KiCad keeps its settings on this computer, one folder for each version.
#[must_use]
pub fn kicad_settings_folder() -> Option<PathBuf> {
    let var = |name| std::env::var_os(name).map(PathBuf::from);
    if cfg!(target_os = "macos") {
        var("HOME").map(|h| h.join("Library/Preferences/kicad"))
    } else if cfg!(windows) {
        var("APPDATA").map(|h| h.join("kicad"))
    } else {
        var("XDG_CONFIG_HOME")
            .or_else(|| var("HOME").map(|h| h.join(".config")))
            .map(|h| h.join("kicad"))
    }
}
