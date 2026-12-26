//! SPICE libraries as vendors publish them, made fit for ngspice.
//!
//! A library is read here and never by ngspice. Of a file with thousands of parts only those that a
//! deck uses go into it, each translated from the dialect of a vendor or freeware simulator. So one line that
//! ngspice can't read no longer keeps the rest of the file from working, two dialects can meet in one
//! circuit, and a command hidden in a downloaded file never reaches the simulator.

mod check;
mod dialect;
mod digital;
pub mod expr;
mod laplace;

pub use check::{PartCheck, PartInfo};

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use thiserror::Error;

/// Larger files are no libraries of parts.
const LARGEST: u64 = 64 << 20;
/// A library that includes itself has to end somewhere.
const DEEPEST: usize = 16;
/// Lines of remarks kept before a definition, and letters after its first line.
const MOST_REMARKS: usize = 24;
const LONGEST_REMARK: usize = 1200;
/// Libraries kept in memory.
const MOST_KEPT: usize = 16;

/// Why a part of a library can't be simulated.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LibraryError {
    #[error("{file}: {why}")]
    File { file: String, why: String },
    #[error("{file}: the file is encrypted. It works only in the simulator it was made for")]
    Encrypted { file: String },
    #[error("`{part}` is not in {file}")]
    Missing { file: String, part: String },
    #[error("`{part}` of {file} calls `{called}`, which the file does not have")]
    Calls {
        file: String,
        part: String,
        called: String,
    },
    #[error("`{part}` of {file} needs a value for `{value}`. Set it on the sheet with `.param {value}=`")]
    Unset {
        file: String,
        part: String,
        value: String,
    },
    #[error("`{part}` can't be simulated, line {line} of {file}: {why} (`{text}`)")]
    Refused {
        file: String,
        part: String,
        line: usize,
        text: String,
        why: String,
    },
}

/// A statement with its continuation lines joined and its comments gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    pub no: usize,
    pub text: String,
    /// Remarks before and after the first line of a definition.
    pub about: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Kind {
    Subcircuit,
    Model,
    Parameter,
    Function,
}

#[derive(Debug, Clone)]
pub(crate) struct Definition {
    pub kind: Kind,
    pub name: String,
    pub lines: Vec<Line>,
    /// A subcircuit whose `.ends` never came.
    pub open: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dialect {
    /// The vendor dialect, the freeware dialect and everything that reads like them.
    Vendor,
    /// Written for ngspice already, with its code models.
    Native,
}

/// Definitions of a library file and of the files it includes.
#[derive(Debug, Clone)]
pub struct Library {
    path: Option<PathBuf>,
    file: String,
    dialect: Dialect,
    definitions: Vec<Definition>,
    index: BTreeMap<(Kind, String), usize>,
    /// The files it came from, as they were when they were read.
    sources: Vec<(PathBuf, Option<std::time::SystemTime>, u64)>,
    /// Elements outside of any subcircuit, as in a file with a piece of a circuit.
    loose: Vec<Line>,
}

/// Names as the deck writes them: upper and lower case are the same, and so are `LM358/NS` and
/// `LM358_NS`.
fn key(name: &str) -> String {
    crate::sanitize_node_name(name).to_ascii_lowercase()
}

impl Library {
    /// Read a file. `may_read` decides about every file that it includes.
    ///
    /// # Errors
    /// A file that can't be read or is encrypted.
    pub fn open(
        path: &Path,
        section: Option<&str>,
        may_read: &dyn Fn(&Path) -> bool,
    ) -> Result<Self, LibraryError> {
        let mut lines = Vec::new();
        let mut sources = Vec::new();
        gather(path, section, may_read, &mut sources, &mut lines)?;
        let mut library = Self::of(&name_of(path), lines);
        library.sources = sources;
        library.path = Some(path.to_path_buf());
        Ok(library)
    }

    /// The same as `open`, from memory while no file has changed. A deck is built many times, and
    /// some libraries have a hundred thousand lines.
    ///
    /// # Errors
    /// A file that can't be read or is encrypted.
    pub fn shared(
        path: &Path,
        section: Option<&str>,
        may_read: &dyn Fn(&Path) -> bool,
    ) -> Result<Arc<Self>, LibraryError> {
        type Known = Vec<(PathBuf, Option<String>, Arc<Library>)>;
        static KNOWN: Mutex<Known> = Mutex::new(Vec::new());
        let known = || {
            KNOWN
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        let section = section.map(str::to_ascii_lowercase);
        let found = known()
            .iter()
            .find(|(p, s, _)| p == path && *s == section)
            .map(|(_, _, l)| Arc::clone(l));
        if let Some(library) = found {
            let same = library
                .sources
                .iter()
                .all(|(p, time, size)| may_read(p) && stamp(p) == (*time, *size));
            if same {
                return Ok(library);
            }
        }
        let library = Arc::new(Self::open(path, section.as_deref(), may_read)?);
        let mut known = known();
        known.retain(|(p, s, _)| !(p == path && *s == section));
        if known.len() >= MOST_KEPT {
            known.remove(0);
        }
        known.push((path.to_path_buf(), section, Arc::clone(&library)));
        Ok(library)
    }

    /// Read the text of a library.
    ///
    /// # Errors
    /// Text that is encrypted.
    pub fn read(file: &str, text: &str) -> Result<Self, LibraryError> {
        if is_encrypted(text) {
            return Err(LibraryError::Encrypted {
                file: file.to_string(),
            });
        }
        Ok(Self::of(file, statements(text)))
    }

    fn of(file: &str, lines: Vec<Line>) -> Self {
        let native = lines.iter().any(|l| {
            let low = l.text.to_ascii_lowercase();
            low.starts_with(".control") || (low.starts_with(".model") && names_code_model(&low))
        });
        let mut library = Self {
            path: None,
            file: file.to_string(),
            dialect: if native {
                Dialect::Native
            } else {
                Dialect::Vendor
            },
            definitions: Vec::new(),
            index: BTreeMap::new(),
            sources: Vec::new(),
            loose: Vec::new(),
        };
        let mut open: Option<Definition> = None;
        let mut depth = 0_usize;
        let mut commands = false;
        for line in lines {
            let first = first_word(&line.text);
            if commands {
                commands = first != ".endc";
                continue;
            }
            match (first.as_str(), &mut open) {
                (".control", _) => commands = true,
                (".subckt" | ".macro", None) => {
                    if let Some(name) = line.text.split_whitespace().nth(1) {
                        open = Some(Definition {
                            kind: Kind::Subcircuit,
                            name: name.to_string(),
                            lines: vec![line.clone()],
                            open: true,
                        });
                        depth = 1;
                    }
                }
                (word, Some(part)) => {
                    depth += usize::from(matches!(word, ".subckt" | ".macro"));
                    if word.starts_with(".ends") || word == ".eom" {
                        depth -= 1;
                    }
                    if depth == 0 {
                        part.open = false;
                        library.definitions.extend(open.take());
                    } else {
                        part.lines.push(line);
                    }
                }
                (".model", None) => library.alone(Kind::Model, line),
                (".func", None) => library.alone(Kind::Function, line),
                (".param" | ".params", None) => {
                    for (name, value) in dialect::parameters(after_word(&line.text)) {
                        library.definitions.push(Definition {
                            kind: Kind::Parameter,
                            lines: vec![Line {
                                no: line.no,
                                text: format!(".param {name}={value}"),
                                about: String::new(),
                            }],
                            name,
                            open: false,
                        });
                    }
                }
                (word, None) if word.starts_with('.') => {}
                (_, None) => library.loose.push(line),
            }
        }
        library.definitions.extend(open);
        for (i, d) in library.definitions.iter().enumerate() {
            library.index.entry((d.kind, key(&d.name))).or_insert(i);
        }
        library
    }

    fn alone(&mut self, kind: Kind, line: Line) {
        let name = after_word(&line.text)
            .split(|c: char| c.is_whitespace() || c == '(')
            .next()
            .unwrap_or("")
            .to_string();
        if !name.is_empty() {
            self.definitions.push(Definition {
                kind,
                name,
                lines: vec![line],
                open: false,
            });
        }
    }

    fn find(&self, kind: Kind, name: &str) -> Option<&Definition> {
        self.index
            .get(&(kind, key(name)))
            .map(|i| &self.definitions[*i])
    }

    /// Whether a subcircuit or model of this name is defined here.
    #[must_use]
    pub fn has(&self, part: &str) -> bool {
        self.find(Kind::Subcircuit, part).is_some() || self.find(Kind::Model, part).is_some()
    }

    /// Names of the subcircuits and models, in the order of the file.
    pub fn parts(&self) -> impl Iterator<Item = &str> {
        self.definitions
            .iter()
            .filter(|d| matches!(d.kind, Kind::Subcircuit | Kind::Model))
            .map(|d| d.name.as_str())
    }

    /// Where it was read from.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    #[must_use]
    pub fn file(&self) -> &str {
        &self.file
    }

    /// Pins of a subcircuit in the order of a call, and those that may be left out after them.
    #[must_use]
    pub fn pins(&self, name: &str) -> Option<(Vec<String>, Vec<String>)> {
        let head = &self.find(Kind::Subcircuit, name)?.lines[0].text;
        dialect::pins_of(head)
    }

    /// Names of the parameters that a call of a subcircuit may set.
    #[must_use]
    pub fn params(&self, name: &str) -> Vec<String> {
        self.find(Kind::Subcircuit, name)
            .map(|d| dialect::params_of(&d.lines[0].text))
            .unwrap_or_default()
    }

    /// The name that a deck calls a part by.
    #[must_use]
    pub fn called(&self, name: &str, with_optional_pins: bool) -> String {
        let written = self
            .find(Kind::Subcircuit, name)
            .or_else(|| self.find(Kind::Model, name))
            .map_or(name, |d| d.name.as_str());
        let mut safe =
            if self.find(Kind::Subcircuit, name).is_some() || self.dialect == Dialect::Native {
                crate::sanitize_node_name(written)
            } else {
                expr::safe_name(written)
            };
        if with_optional_pins {
            safe.push_str(dialect::WITH_ALL_PINS);
        }
        safe
    }

    /// Text for ngspice of one part and all it is made of.
    ///
    /// # Errors
    /// The first line that has no counterpart in ngspice.
    pub fn part(&self, name: &str) -> Result<String, LibraryError> {
        self.part_with(name, &BTreeSet::new()).map(|t| t.text)
    }

    /// The same for a deck that gives some parameters a value, in lower case.
    ///
    /// # Errors
    /// The first line that has no counterpart in ngspice.
    pub fn part_with(
        &self,
        name: &str,
        given: &BTreeSet<String>,
    ) -> Result<Translated, LibraryError> {
        if !self.has(name) {
            return Err(LibraryError::Missing {
                file: self.file.clone(),
                part: name.to_string(),
            });
        }
        let mut wanted = Wanted::default();
        wanted.subcircuits.insert(key(name));
        wanted.models.insert(key(name));
        let mut names = Names::default();
        let lines = self.take(wanted, &mut names)?;
        if self.dialect == Dialect::Vendor {
            let calls = Wanted::by(lines.iter().map(String::as_str)).subcircuits;
            let has: BTreeSet<String> = lines
                .iter()
                .flat_map(|l| defines(l))
                .map(|(_, n)| n)
                .collect();
            if let Some(called) = calls.into_iter().find(|c| !has.contains(c)) {
                return Err(LibraryError::Calls {
                    file: self.file.clone(),
                    part: name.to_string(),
                    called: called.to_uppercase(),
                });
            }
        }
        // A name may be defined by a part around the one that uses it.
        let defined: BTreeSet<String> = lines
            .iter()
            .filter(|l| l.starts_with(".param") || l.starts_with(".subckt"))
            .flat_map(|l| dialect::assignments(l))
            .map(|(n, _)| n.to_ascii_lowercase())
            .collect();
        match names
            .unknown
            .into_iter()
            .filter(|n| !given.contains(&n.to_ascii_lowercase()))
            .find(|n| !defined.contains(&expr::safe_name(n).to_ascii_lowercase()))
        {
            Some(value) => Err(LibraryError::Unset {
                file: self.file.clone(),
                part: name.to_string(),
                value,
            }),
            None => Ok(Translated {
                text: lines.join("\n"),
                ignored: names.ignored.into_iter().collect(),
            }),
        }
    }

    /// Lines for ngspice of all that the lines of a deck refer to. What is in `done` is there already.
    fn take(&self, first: Wanted, names: &mut Names) -> Result<Vec<String>, LibraryError> {
        let mut out = Vec::new();
        let mut next = vec![first];
        while let Some(wanted) = next.pop() {
            for (kind, asked) in [
                (Kind::Parameter, &wanted.words),
                (Kind::Function, &wanted.words),
                (Kind::Model, &wanted.models),
                (Kind::Subcircuit, &wanted.subcircuits),
            ] {
                for name in asked {
                    let Some(part) = self.find(kind, name) else {
                        continue;
                    };
                    if !names.done.insert((kind, name.clone())) {
                        continue;
                    }
                    let refused = |line: &Line, why: String| LibraryError::Refused {
                        file: self.file.clone(),
                        part: part.name.clone(),
                        line: line.no,
                        text: line.text.chars().take(80).collect(),
                        why,
                    };
                    if part.open {
                        return Err(refused(
                            &part.lines[0],
                            "its `.ends` is missing".to_string(),
                        ));
                    }
                    let lines = match self.dialect {
                        Dialect::Native => native(part),
                        Dialect::Vendor => {
                            let mut found = dialect::translate(self, part)
                                .map_err(|(line, why)| refused(&line, why))?;
                            names.unknown.append(&mut found.unknown);
                            names.ignored.append(&mut found.ignored);
                            found.lines
                        }
                    };
                    out.extend(lines);
                    next.push(Wanted::by(part.lines.iter().map(|l| l.text.as_str())));
                }
            }
        }
        Ok(out)
    }
}

fn native(part: &Definition) -> Vec<String> {
    let mut lines: Vec<String> = part.lines.iter().map(|l| l.text.clone()).collect();
    if let Some(head) = lines.first_mut() {
        *head = head.replacen(&part.name, &crate::sanitize_node_name(&part.name), 1);
    }
    if part.kind == Kind::Subcircuit {
        lines.push(".ends".to_string());
    }
    lines
}

/// A part for ngspice.
#[derive(Debug, Clone)]
pub struct Translated {
    pub text: String,
    /// Parameters of its models that ngspice does not have, so they do nothing.
    pub ignored: Vec<String>,
}

/// Names that a `.param` line gives a value, in lower case.
#[must_use]
pub fn params_set(line: &str) -> Vec<String> {
    dialect::parameters(line)
        .into_iter()
        .map(|(name, _)| name.to_ascii_lowercase())
        .collect()
}

/// Names met while parts are taken from libraries.
#[derive(Debug, Default)]
struct Names {
    /// What the deck has already.
    done: BTreeSet<(Kind, String)>,
    /// What something else has to define.
    unknown: BTreeSet<String>,
    ignored: BTreeSet<String>,
}

/// Every library that a deck includes, and what of them it uses.
#[derive(Debug, Default)]
pub struct Shelf {
    libraries: Vec<Arc<Library>>,
}

impl Shelf {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.libraries.is_empty()
    }

    pub fn add(&mut self, library: Arc<Library>) {
        self.libraries.push(library);
    }

    /// Lines to add to a deck, given the lines that it has.
    ///
    /// # Errors
    /// The first line of a part in use that has no counterpart in ngspice.
    pub fn lines_for(&self, deck: &[&str]) -> Result<Vec<String>, LibraryError> {
        let mut names = Names {
            done: deck.iter().flat_map(|l| defines(l)).collect(),
            ..Names::default()
        };
        let mut out = Vec::new();
        for library in &self.libraries {
            let mut wanted = Wanted::by(deck.iter().copied());
            for line in &library.loose {
                wanted.add(&line.text);
            }
            out.extend(library.take(wanted, &mut names)?);
            out.extend(library.loose.iter().map(|l| l.text.clone()));
        }
        // A library may use a part of another one.
        loop {
            let before = names.done.len();
            for library in &self.libraries {
                let wanted = Wanted::by(out.iter().map(String::as_str));
                let more = library.take(wanted, &mut names)?;
                out.extend(more);
            }
            if names.done.len() == before {
                return Ok(out);
            }
        }
    }
}

/// What a line of the deck defines itself.
fn defines(line: &str) -> Vec<(Kind, String)> {
    let kind = match first_word(line).as_str() {
        ".subckt" | ".macro" => Kind::Subcircuit,
        ".model" => Kind::Model,
        ".param" => {
            return dialect::assignments(after_word(line))
                .into_iter()
                .map(|(name, _)| (Kind::Parameter, key(&name)))
                .collect()
        }
        _ => return Vec::new(),
    };
    line.split(|c: char| c.is_whitespace() || c == '(')
        .filter(|w| !w.is_empty())
        .nth(1)
        .map(|name| (kind, key(name)))
        .into_iter()
        .collect()
}

/// Names that lines refer to.
#[derive(Debug, Default)]
struct Wanted {
    subcircuits: BTreeSet<String>,
    models: BTreeSet<String>,
    words: BTreeSet<String>,
}

impl Wanted {
    fn by<'a>(lines: impl Iterator<Item = &'a str>) -> Self {
        let mut wanted = Self::default();
        for line in lines {
            wanted.add(line);
        }
        wanted
    }

    fn add(&mut self, line: &str) {
        let line = line.trim();
        let first = line.chars().next().unwrap_or('*').to_ascii_lowercase();
        if matches!(first, '*' | '\0') {
            return;
        }
        let separates = |c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')');
        let plain = || line.split(separates).filter(|w| !w.is_empty());
        if first == 'x' {
            let mut last = None;
            for word in plain().skip(1) {
                if word.contains('=') || word.to_ascii_lowercase().starts_with("params:") {
                    break;
                }
                last = Some(word);
            }
            self.subcircuits.extend(last.map(|name| {
                let name = key(name);
                name.strip_suffix(dialect::WITH_ALL_PINS)
                    .map_or_else(|| name.clone(), str::to_string)
            }));
        }
        if matches!(
            first,
            'd' | 'q' | 'm' | 'j' | 's' | 'w' | 'r' | 'c' | 'l' | 'o' | 'b' | 'z' | 'u' | 'k' | 'a'
        ) {
            self.models.extend(plain().skip(3).map(key));
        }
        if first == '.' {
            for word in plain() {
                let low = word.to_ascii_lowercase();
                if let Some(base) = low.strip_prefix("ako:") {
                    self.models.insert(key(base));
                }
            }
        }
        let word = |c: char| !(c.is_alphanumeric() || c == '_');
        for w in line.split(word).filter(|w| !w.is_empty()) {
            if w.starts_with(|c: char| c.is_alphabetic() || c == '_') {
                self.words.insert(key(w));
            }
        }
    }
}

fn name_of(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into(),
    )
}

fn gather(
    path: &Path,
    section: Option<&str>,
    may_read: &dyn Fn(&Path) -> bool,
    sources: &mut Vec<(PathBuf, Option<std::time::SystemTime>, u64)>,
    out: &mut Vec<Line>,
) -> Result<(), LibraryError> {
    let fails = |why: &str| LibraryError::File {
        file: name_of(path),
        why: why.to_string(),
    };
    // A file with sections may name itself once for each of them.
    if sources.iter().filter(|(p, ..)| p == path).count() > DEEPEST {
        return Err(fails("it includes itself"));
    }
    if !may_read(path) {
        return Err(fails("it lies outside of the project"));
    }
    std::fs::metadata(path).map_err(|e| fails(&e.to_string()))?;
    let (time, size) = stamp(path);
    sources.push((path.to_path_buf(), time, size));
    if size > LARGEST {
        return Err(fails("it is larger than 64 MB"));
    }
    let bytes = std::fs::read(path).map_err(|e| fails(&e.to_string()))?;
    let text = decoded(&bytes);
    if is_encrypted(&text) {
        return Err(LibraryError::Encrypted {
            file: name_of(path),
        });
    }
    let mut inside = section.is_none();
    for line in statements(&text) {
        let word = first_word(&line.text);
        let rest = after_word(&line.text);
        let mut words = quoted_words(rest);
        if section.is_some() && !inside {
            inside = word == ".lib"
                && words.len() == 1
                && section.is_some_and(|s| s.eq_ignore_ascii_case(&words[0]));
            continue;
        }
        match word.as_str() {
            ".endl" if section.is_some() => return Ok(()),
            ".include" | ".inc" | ".lib" if !words.is_empty() => {
                let name = words.remove(0).replace('\\', "/");
                let other: PathBuf = path.parent().unwrap_or(Path::new("")).join(&name);
                // `.lib tt` alone opens a section in a file with several.
                if words.is_empty() && word == ".lib" && !other.is_file() {
                    continue;
                }
                gather(
                    &other,
                    words.first().map(String::as_str),
                    may_read,
                    sources,
                    out,
                )?;
            }
            _ => out.push(line),
        }
    }
    if inside {
        Ok(())
    } else {
        Err(fails(&format!(
            "it has no section `{}`",
            section.unwrap_or_default()
        )))
    }
}

fn stamp(path: &Path) -> (Option<std::time::SystemTime>, u64) {
    std::fs::metadata(path).map_or((None, 0), |m| (m.modified().ok(), m.len()))
}

fn quoted_words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text.trim();
    while let Some(first) = rest.chars().next() {
        let (word, tail) = if matches!(first, '"' | '\'') {
            rest[1..].split_once(first).unwrap_or((&rest[1..], ""))
        } else {
            rest.split_once(char::is_whitespace).unwrap_or((rest, ""))
        };
        out.push(word.to_string());
        rest = tail.trim_start();
    }
    out
}

/// Libraries come in UTF-8, in UTF-16 from the freeware dialect, and in the code page of old Windows.
fn decoded(bytes: &[u8]) -> String {
    let wide = |little: bool, from: usize| {
        let units: Vec<u16> = bytes[from..]
            .chunks_exact(2)
            .map(|p| {
                if little {
                    u16::from_le_bytes([p[0], p[1]])
                } else {
                    u16::from_be_bytes([p[0], p[1]])
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xff, 0xfe, ..] => wide(true, 2),
        [0xfe, 0xff, ..] => wide(false, 2),
        [a, 0, b, 0, ..] if *a != 0 && *b != 0 => wide(true, 0),
        _ => std::str::from_utf8(bytes).map_or_else(
            |_| bytes.iter().map(|b| char::from(*b)).collect(),
            |t| t.trim_start_matches('\u{feff}').to_string(),
        ),
    }
}

fn is_encrypted(text: &str) -> bool {
    text.contains("$CDNENC")
        || text
            .lines()
            .take(5)
            .any(|l| l.to_ascii_lowercase().contains("spice encrypted file"))
}

/// Lines with their continuations joined, without comments.
fn statements(text: &str) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    // Whether the last line was a comment that a `+` may go on with.
    let mut remark = false;
    let mut remarks: Vec<&str> = Vec::new();
    for (i, raw) in text.split('\n').flat_map(|l| l.split('\r')).enumerate() {
        let line = uncommented(raw).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(text) = line.strip_prefix('*') {
            remark = text.starts_with(|c: char| c.is_ascii_alphabetic());
            let text = text.trim_end().trim_start_matches('*');
            match out.last_mut().filter(|_| remarks.is_empty()) {
                // Right after the head of a subcircuit, or before anything else.
                Some(head) if is_head(&head.text) && head.about.len() < LONGEST_REMARK => {
                    head.about.push_str(text);
                    head.about.push('\n');
                }
                _ => remarks.push(text),
            }
            continue;
        }
        if line.starts_with('+') && remark && !line.contains('=') {
            continue;
        }
        remark = false;
        if let (Some(rest), Some(last)) = (line.strip_prefix('+'), out.last_mut()) {
            last.text.push(' ');
            last.text.push_str(rest.trim());
        } else {
            let about = if is_head(line) {
                let from = remarks.len().saturating_sub(MOST_REMARKS);
                remarks[from..].iter().flat_map(|r| [*r, "\n"]).collect()
            } else {
                String::new()
            };
            remarks.clear();
            out.push(Line {
                no: i + 1,
                text: line.to_string(),
                about,
            });
        }
    }
    out
}

fn is_head(line: &str) -> bool {
    let word = first_word(line);
    word == ".subckt" || word == ".model"
}

/// `;` begins a comment. So does `$`, unless a name follows it at once, as in `$G_DPWR`.
fn uncommented(line: &str) -> &str {
    let mut before = ' ';
    let mut quoted = false;
    for (i, c) in line.char_indices() {
        if c == '"' {
            quoted = !quoted;
        }
        let after = line[i + c.len_utf8()..].chars().next().unwrap_or(' ');
        if !quoted && (c == ';' || (c == '$' && before.is_whitespace() && after.is_whitespace())) {
            return &line[..i];
        }
        before = c;
    }
    line
}

fn first_word(line: &str) -> String {
    line.split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn after_word(line: &str) -> &str {
    line.trim_start()
        .split_once(char::is_whitespace)
        .map_or("", |(_, rest)| rest.trim())
}

/// A code model of ngspice, which no vendor library has.
fn names_code_model(model: &str) -> bool {
    let kind = model
        .split(|c: char| c.is_whitespace() || c == '(')
        .filter(|w| !w.is_empty())
        .nth(2)
        .unwrap_or("");
    kind.starts_with("d_")
        || matches!(
            kind,
            "adc_bridge" | "dac_bridge" | "s_xfer" | "gain" | "aswitch" | "pswitch" | "sidiode"
        )
}
