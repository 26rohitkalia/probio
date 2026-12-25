//! Work in the board that KiCad has open, over KiCad's own API: select parts and tracks there, ask
//! what is selected, and change the width of tracks as one step that KiCad can undo.
//!
//! KiCad 9 and later answer on a socket of this computer if "Enable KiCad API" is ticked in its
//! preferences. A request is one protobuf message in one message of the request/reply protocol of
//! nng. Both are simple enough to be written out here for the few messages that are needed.

use std::collections::HashSet;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use wire::{read, Fields, Message};

/// KiCad answers between two frames of its window, but not while a dialog is open in it.
const PATIENCE: Duration = Duration::from_millis(1500);
/// A larger answer is no answer to anything that is asked here.
const LONGEST_ANSWER: u64 = 256 << 20;

/// A board among the kinds of document.
const PCB: u64 = 3;
/// How a commit ends.
const KEEP: u64 = 1;
const DROP: u64 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveError {
    /// No KiCad answers on this computer: none runs, or its API is not turned on.
    NotThere,
    /// It is there, but doesn't answer. A dialog is open in it, most likely.
    Busy,
    /// KiCad says no, with its own reason.
    Refused(String),
}

impl std::fmt::Display for LiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotThere => f.write_str(
                "KiCad can't be reached. Turn on Preferences › Plugins › Enable KiCad API there",
            ),
            Self::Busy => f.write_str("KiCad doesn't answer. Close the dialog that is open in it"),
            Self::Refused(why) => write!(f, "KiCad: {why}"),
        }
    }
}

impl std::error::Error for LiveError {}

/// What is selected in the board editor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Picked {
    /// Ids of footprints, of pads by their footprint if KiCad says it, and of tracks.
    pub ids: Vec<String>,
    /// Nets of what is selected.
    pub nets: Vec<String>,
}

/// A board that is open in KiCad.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenBoard {
    pub file: PathBuf,
    /// How KiCad calls it.
    document: Vec<u8>,
}

/// One running KiCad.
#[derive(Debug, Clone)]
pub struct Kicad {
    address: PathBuf,
}

impl Kicad {
    /// Every place where a KiCad of this user may listen, the usual one first.
    #[must_use]
    pub fn all() -> Vec<Self> {
        let mut places = Vec::new();
        if let Some(named) = std::env::var_os("KICAD_API_SOCKET") {
            let named = PathBuf::from(named);
            let plain = named.to_str().and_then(|s| s.strip_prefix("ipc://"));
            places.push(plain.map_or(named.clone(), PathBuf::from));
        }
        let mut folders = vec![if cfg!(target_os = "macos") {
            PathBuf::from("/tmp/kicad")
        } else {
            std::env::temp_dir().join("kicad")
        }];
        if cfg!(target_os = "linux") {
            folders.push(PathBuf::from("/tmp/kicad"));
            if let Some(home) = std::env::var_os("HOME") {
                folders.push(Path::new(&home).join(".var/app/org.kicad.KiCad/cache/tmp/kicad"));
            }
        }
        for folder in folders {
            places.push(folder.join("api.sock"));
            // A second KiCad adds its process to the name.
            let others = std::fs::read_dir(&folder).into_iter().flatten().flatten();
            places.extend(others.map(|e| e.path()).filter(|p| {
                let name = p.file_name().map(|n| n.to_string_lossy());
                name.is_some_and(|n| n.starts_with("api-") && n.ends_with(".sock"))
            }));
        }
        let mut seen = HashSet::new();
        places.retain(|p| seen.insert(p.clone()));
        places.into_iter().map(|address| Self { address }).collect()
    }

    #[must_use]
    pub fn at(address: PathBuf) -> Self {
        Self { address }
    }

    /// The KiCad that has this board open, and the board in it.
    pub fn with_board(file: &Path) -> Result<(Self, OpenBoard), LiveError> {
        let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let wanted = real(file);
        let mut why = LiveError::NotThere;
        for kicad in Self::all() {
            match kicad.boards() {
                Ok(boards) => {
                    if let Some(board) = boards.into_iter().find(|b| real(&b.file) == wanted) {
                        return Ok((kicad, board));
                    }
                    why = LiveError::Refused("this board is not open".to_string());
                }
                Err(LiveError::NotThere) => {}
                Err(e) => why = e,
            }
        }
        Err(why)
    }

    /// The version as KiCad writes it.
    pub fn version(&self) -> Result<String, LiveError> {
        let said = self.ask("kiapi.common.commands.GetVersion", &Message::new())?;
        Ok(said.inner(1).text(4))
    }

    pub fn boards(&self) -> Result<Vec<OpenBoard>, LiveError> {
        let asked = Message::new().number(1, PCB);
        let said = self.ask("kiapi.common.commands.GetOpenDocuments", &asked)?;
        Ok(said
            .all(1)
            .filter_map(|document| {
                let fields = read(document)?;
                let name = fields.text(4);
                let folder = fields.inner(5).text(2);
                (!name.is_empty()).then(|| OpenBoard {
                    file: Path::new(&folder).join(name),
                    document: document.to_vec(),
                })
            })
            .collect())
    }

    /// The board as it is now, in the format of its file, with what was not saved yet.
    pub fn text(&self, board: &OpenBoard) -> Result<String, LiveError> {
        let asked = Message::new().raw(1, &board.document);
        let said = self.ask("kiapi.common.commands.SaveDocumentToString", &asked)?;
        Ok(said.text(2))
    }

    /// Select these items and nothing else, and bring them into view. Says how many KiCad knows.
    pub fn select(&self, board: &OpenBoard, ids: &[String]) -> Result<usize, LiveError> {
        self.ask(
            "kiapi.common.commands.ClearSelection",
            &Message::new().message(1, &board.header()),
        )?;
        let mut asked = Message::new().message(1, &board.header());
        for id in ids {
            asked = asked.message(2, &Message::new().text(1, id));
        }
        let said = self.ask("kiapi.common.commands.AddToSelection", &asked)?;
        let count = said.all(1).count();
        if count > 0 {
            let zoom = Message::new().text(1, "common.Control.zoomFitSelection");
            // It is selected, whether or not the view moves.
            let _ = self.ask("kiapi.common.commands.RunAction", &zoom);
        }
        Ok(count)
    }

    pub fn selected(&self, board: &OpenBoard) -> Result<Picked, LiveError> {
        let asked = Message::new().message(1, &board.header());
        let said = self.ask("kiapi.common.commands.GetSelection", &asked)?;
        let mut out = Picked::default();
        for item in said.all(1).filter_map(read) {
            let kind = item.text(1);
            let Some(item) = item.bytes(2).and_then(read) else {
                continue;
            };
            let net = match kind.rsplit('.').next() {
                Some("Track") => item.inner(7).text(2),
                Some("Arc") => item.inner(8).text(2),
                Some("Via") => item.inner(5).text(2),
                Some("Pad") => item.inner(4).text(2),
                Some("Zone") => item.inner(6).inner(8).text(2),
                _ => String::new(),
            };
            out.ids.push(item.inner(1).text(1));
            if !net.is_empty() && !out.nets.contains(&net) {
                out.nets.push(net);
            }
        }
        Ok(out)
    }

    /// Give tracks another width, in millimetres, as one step in KiCad's undo list. Either all of
    /// them change or none. Nothing is saved.
    pub fn set_widths(
        &self,
        board: &OpenBoard,
        widths: &[(String, f64)],
        note: &str,
    ) -> Result<(), LiveError> {
        let mut asked = Message::new().message(1, &board.header());
        for (id, _) in widths {
            asked = asked.message(2, &Message::new().text(1, id));
        }
        let said = self.ask("kiapi.common.commands.GetItemsById", &asked)?;
        let mut changed = Message::new().message(1, &board.header());
        let mut found = 0;
        for any in said.all(3).filter_map(read) {
            let (kind, Some(item)) = (any.text(1), any.bytes(2).and_then(read)) else {
                continue;
            };
            let width = match kind.rsplit('.').next() {
                Some("Track") => 4,
                Some("Arc") => 5,
                _ => continue,
            };
            let id = item.inner(1).text(1);
            let Some((_, mm)) = widths.iter().find(|(own, _)| *own == id) else {
                continue;
            };
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let nm = (mm * 1e6).round() as u64;
            let item = item.with(width, &Message::new().number(1, nm));
            changed = changed.message(2, &Message::new().text(1, &kind).message(2, &item));
            found += 1;
        }
        if found != widths.len() {
            return Err(LiveError::Refused(
                "some of these tracks are no longer on the board. Save it there first".to_string(),
            ));
        }
        let header = Message::new().message(1, &board.header());
        let commit = self.ask("kiapi.common.commands.BeginCommit", &header)?;
        let commit = Message::new().text(1, &commit.inner(1).text(1));
        let end = |how: u64| {
            let asked = Message::new()
                .message(1, &commit)
                .number(2, how)
                .text(3, note)
                .message(4, &board.header());
            self.ask("kiapi.common.commands.EndCommit", &asked)
        };
        let said = match self.ask("kiapi.common.commands.UpdateItems", &changed) {
            Ok(said) => said,
            Err(e) => {
                let _ = end(DROP);
                return Err(e);
            }
        };
        let refused = said.all(3).filter_map(read).find_map(|one| {
            let status = one.inner(1);
            (status.value(1) != 1).then(|| status.text(2))
        });
        if let Some(why) = refused {
            let _ = end(DROP);
            return Err(LiveError::Refused(if why.is_empty() {
                "a track can't be changed".to_string()
            } else {
                why
            }));
        }
        end(KEEP).map(|_| ())
    }

    /// Send one command and wait for its answer.
    fn ask(&self, kind: &str, command: &Message) -> Result<Fields, LiveError> {
        let request = Message::new()
            .message(
                1,
                &Message::new().text(2, &format!("probio-{}", std::process::id())),
            )
            .message(
                2,
                &Message::new()
                    .text(1, &format!("type.googleapis.com/{kind}"))
                    .message(2, command),
            );
        let address = self.address.clone();
        let (tell, hear) = mpsc::channel();
        // A pipe of Windows has no time limit of its own.
        std::thread::spawn(move || {
            let _ = tell.send(exchange(&address, request.bytes()));
        });
        let answer = match hear.recv_timeout(PATIENCE) {
            Ok(Ok(answer)) => answer,
            Ok(Err(e)) if e.kind() == io::ErrorKind::InvalidData => {
                return Err(LiveError::Refused("its answer can't be read".to_string()))
            }
            Ok(Err(_)) => return Err(LiveError::NotThere),
            Err(_) => return Err(LiveError::Busy),
        };
        let answer = read(&answer)
            .ok_or_else(|| LiveError::Refused("its answer can't be read".to_string()))?;
        let status = answer.inner(2);
        match status.value(1) {
            1 => Ok(answer.inner(3).inner(2)),
            2 | 4 | 7 => Err(LiveError::Busy),
            5 | 8 => Err(LiveError::Refused(
                "this version doesn't offer that yet".to_string(),
            )),
            _ => Err(LiveError::Refused(status.text(2))),
        }
    }
}

impl OpenBoard {
    fn header(&self) -> Message {
        Message::new().raw(1, &self.document)
    }
}

/// One request and its reply, as nng sends them: a greeting that names the protocol, then the length
/// and a number that the reply repeats.
fn exchange(address: &Path, request: &[u8]) -> io::Result<Vec<u8>> {
    const NUMBER: [u8; 4] = [0x80, 0, 0, 1];
    let bad = |what| io::Error::new(io::ErrorKind::InvalidData, what);
    let mut line = connect(address)?;
    line.write_all(&[0, b'S', b'P', 0, 0, 0x30, 0, 0])?;
    let mut greeting = [0; 8];
    line.read_exact(&mut greeting)?;
    if greeting[..6] != [0, b'S', b'P', 0, 0, 0x31] {
        return Err(bad("not a server of this protocol"));
    }
    let mut out = vec![1];
    out.extend((request.len() as u64 + 4).to_be_bytes());
    out.extend(NUMBER);
    out.extend(request);
    line.write_all(&out)?;
    line.flush()?;
    let mut head = [0; 13];
    line.read_exact(&mut head)?;
    let length = u64::from_be_bytes([
        head[1], head[2], head[3], head[4], head[5], head[6], head[7], head[8],
    ]);
    if head[0] != 1 || !(4..=LONGEST_ANSWER).contains(&length) || head[9..] != NUMBER {
        return Err(bad("not a reply"));
    }
    let mut body = Vec::new();
    line.take(length - 4).read_to_end(&mut body)?;
    if body.len() as u64 != length - 4 {
        return Err(bad("the reply ends early"));
    }
    Ok(body)
}

#[cfg(unix)]
fn connect(address: &Path) -> io::Result<std::os::unix::net::UnixStream> {
    let line = std::os::unix::net::UnixStream::connect(address)?;
    line.set_read_timeout(Some(PATIENCE * 2))?;
    line.set_write_timeout(Some(PATIENCE * 2))?;
    Ok(line)
}

/// nng puts what is a socket elsewhere into a named pipe.
#[cfg(windows)]
fn connect(address: &Path) -> io::Result<std::fs::File> {
    let pipe = format!(r"\\.\pipe\{}", address.display());
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(pipe)
}

/// As much of protobuf as the messages above take. Fields that are not known are kept as they are, so
/// that an item goes back to KiCad with everything it came with.
mod wire {
    #[derive(Debug, Clone, Default)]
    pub struct Message(Vec<u8>);

    impl Message {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn bytes(&self) -> &[u8] {
            &self.0
        }

        fn varint(&mut self, mut v: u64) {
            while v > 0x7f {
                self.0.push((v & 0x7f) as u8 | 0x80);
                v >>= 7;
            }
            self.0.push((v & 0x7f) as u8);
        }

        pub fn number(mut self, field: u32, v: u64) -> Self {
            self.varint(u64::from(field) << 3);
            self.varint(v);
            self
        }

        pub fn raw(mut self, field: u32, bytes: &[u8]) -> Self {
            self.varint(u64::from(field) << 3 | 2);
            self.varint(bytes.len() as u64);
            self.0.extend(bytes);
            self
        }

        pub fn text(self, field: u32, text: &str) -> Self {
            self.raw(field, text.as_bytes())
        }

        pub fn message(self, field: u32, inner: &Message) -> Self {
            self.raw(field, &inner.0)
        }
    }

    #[derive(Debug, Clone, PartialEq)]
    enum Value {
        Number(u64),
        /// Of four or eight bytes, which nothing here looks into.
        Fixed(u8, Vec<u8>),
        Bytes(Vec<u8>),
    }

    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct Fields(Vec<(u32, Value)>);

    /// The fields of a message. None if it is none.
    pub fn read(mut from: &[u8]) -> Option<Fields> {
        let mut out = Vec::new();
        while !from.is_empty() {
            let key = varint(&mut from)?;
            let field = u32::try_from(key >> 3).ok().filter(|f| *f > 0)?;
            let kind = (key & 7) as u8;
            let value = match kind {
                0 => Value::Number(varint(&mut from)?),
                1 | 5 => Value::Fixed(
                    kind,
                    take(&mut from, if kind == 1 { 8 } else { 4 })?.to_vec(),
                ),
                2 => {
                    let n = usize::try_from(varint(&mut from)?).ok()?;
                    Value::Bytes(take(&mut from, n)?.to_vec())
                }
                _ => return None,
            };
            out.push((field, value));
        }
        Some(Fields(out))
    }

    fn take<'a>(from: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
        let (head, rest) = (from.get(..n)?, from.get(n..)?);
        *from = rest;
        Some(head)
    }

    fn varint(from: &mut &[u8]) -> Option<u64> {
        let mut out = 0;
        for shift in (0..64).step_by(7) {
            let byte = take(from, 1)?[0];
            out |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(out);
            }
        }
        None
    }

    impl Fields {
        /// Every field with this number that holds bytes.
        pub fn all(&self, field: u32) -> impl Iterator<Item = &[u8]> {
            self.0.iter().filter_map(move |(f, v)| match v {
                Value::Bytes(b) if *f == field => Some(b.as_slice()),
                _ => None,
            })
        }

        pub fn bytes(&self, field: u32) -> Option<&[u8]> {
            self.all(field).last()
        }

        /// The message in a field. Empty if there is none, as protobuf has it.
        pub fn inner(&self, field: u32) -> Fields {
            self.bytes(field).and_then(read).unwrap_or_default()
        }

        pub fn text(&self, field: u32) -> String {
            let bytes = self.bytes(field).unwrap_or_default();
            String::from_utf8_lossy(bytes).into_owned()
        }

        pub fn value(&self, field: u32) -> u64 {
            let found = self.0.iter().rev().find_map(|(f, v)| match v {
                Value::Number(n) if *f == field => Some(*n),
                _ => None,
            });
            found.unwrap_or(0)
        }

        /// The same message with one field replaced.
        pub fn with(&self, field: u32, value: &Message) -> Message {
            let mut out = Message::new();
            for (f, v) in self.0.iter().filter(|(f, _)| *f != field) {
                match v {
                    Value::Number(n) => out = out.number(*f, *n),
                    Value::Bytes(b) => out = out.raw(*f, b),
                    Value::Fixed(kind, b) => {
                        out.varint(u64::from(*f) << 3 | u64::from(*kind));
                        out.0.extend(b);
                    }
                }
            }
            out.message(field, value)
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::{Arc, Mutex};

    /// A KiCad with one board of two tracks and a part. It answers as the real one was seen to do.
    #[derive(Default)]
    struct Fake {
        /// Id and width of each track.
        tracks: Vec<(String, u64)>,
        selected: Vec<String>,
        asked: Vec<String>,
        /// Refuse this command, with a status.
        refuse: Option<(&'static str, u64)>,
        frozen: bool,
    }

    fn any(kind: &str, message: &Message) -> Message {
        let name = format!("type.googleapis.com/kiapi.{kind}");
        Message::new().text(1, &name).message(2, message)
    }

    fn id(text: &str) -> Message {
        Message::new().text(1, text)
    }

    impl Fake {
        fn track(&self, wanted: &str) -> Option<Message> {
            let (own, width) = self.tracks.iter().find(|(own, _)| own == wanted)?;
            let end = Message::new().number(1, 5_000_000);
            Some(any(
                "board.types.Track",
                &Message::new()
                    .message(1, &id(own))
                    .message(2, &end)
                    .message(4, &Message::new().number(1, *width))
                    .message(7, &Message::new().text(2, "/SCK"))
                    // Something from a later version.
                    .number(77, 5),
            ))
        }

        fn answer(&mut self, request: &[u8]) -> Message {
            let request = read(request).unwrap();
            let kind = request.inner(2).text(1);
            let kind = kind.rsplit('.').next().unwrap().to_string();
            let asked = request.inner(2).inner(2);
            self.asked.push(kind.clone());
            let status = |code: u64, why: &str| Message::new().number(1, code).text(2, why);
            if let Some((_, code)) = self.refuse.filter(|(what, _)| *what == kind) {
                return Message::new().message(2, &status(code, "not now"));
            }
            let ids = |f: &Fields| -> Vec<String> {
                f.all(2).map(|i| read(i).unwrap().text(1)).collect()
            };
            let said = match kind.as_str() {
                "GetVersion" => {
                    Message::new().message(1, &Message::new().number(1, 10).text(4, "10.0.6"))
                }
                "GetOpenDocuments" => Message::new().message(
                    1,
                    &Message::new()
                        .number(1, PCB)
                        .text(4, "b.kicad_pcb")
                        .message(5, &Message::new().text(1, "b").text(2, "/boards/b")),
                ),
                "SaveDocumentToString" => Message::new().text(2, "(kicad_pcb)"),
                "ClearSelection" => {
                    self.selected.clear();
                    Message::new()
                }
                "AddToSelection" | "GetSelection" => {
                    self.selected.extend(ids(&asked));
                    let known = self.selected.iter().map(|i| {
                        self.track(i).unwrap_or_else(|| {
                            any(
                                "board.types.FootprintInstance",
                                &Message::new().message(1, &id(i)),
                            )
                        })
                    });
                    known.fold(Message::new(), |all, one| all.message(1, &one))
                }
                "GetItemsById" => ids(&asked)
                    .iter()
                    .filter_map(|i| self.track(i))
                    .fold(Message::new().number(2, 1), |all, one| all.message(3, &one)),
                "BeginCommit" => Message::new().message(1, &id("commit")),
                "UpdateItems" => {
                    let mut out = Message::new().number(2, 1);
                    for item in asked.all(2) {
                        let item = read(item).unwrap().inner(2);
                        assert_eq!(item.value(77), 5, "what is not known is kept");
                        assert_eq!(item.inner(2).value(1), 5_000_000);
                        let own = item.inner(1).text(1);
                        let track = self.tracks.iter_mut().find(|(o, _)| *o == own).unwrap();
                        track.1 = item.inner(4).value(1);
                        out = out.message(3, &Message::new().message(1, &status(1, "")));
                    }
                    out
                }
                "EndCommit" => {
                    assert_eq!(asked.inner(1).text(1), "commit");
                    self.asked.push(format!("how {}", asked.value(2)));
                    Message::new()
                }
                _ => Message::new(),
            };
            Message::new()
                .message(2, &status(1, ""))
                .message(3, &any("x.Response", &said))
        }
    }

    fn start(name: &str, fake: Fake) -> (Kicad, Arc<Mutex<Fake>>) {
        let place = std::env::temp_dir().join(format!("pb-{name}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&place);
        let door = UnixListener::bind(&place).unwrap();
        let fake = Arc::new(Mutex::new(fake));
        let inside = Arc::clone(&fake);
        std::thread::spawn(move || {
            for line in door.incoming() {
                let mut line = line.unwrap();
                let mut greeting = [0; 8];
                line.read_exact(&mut greeting).unwrap();
                assert_eq!(greeting, [0, b'S', b'P', 0, 0, 0x30, 0, 0]);
                line.write_all(&[0, b'S', b'P', 0, 0, 0x31, 0, 0]).unwrap();
                let mut head = [0; 13];
                line.read_exact(&mut head).unwrap();
                let n = u64::from_be_bytes(head[1..9].try_into().unwrap()) - 4;
                let mut body = vec![0; usize::try_from(n).unwrap()];
                line.read_exact(&mut body).unwrap();
                let answer = {
                    let mut fake = inside.lock().unwrap();
                    if fake.frozen {
                        std::mem::forget(line);
                        continue;
                    }
                    fake.answer(&body)
                };
                let mut out = vec![1];
                out.extend((answer.bytes().len() as u64 + 4).to_be_bytes());
                out.extend(&head[9..]);
                out.extend(answer.bytes());
                line.write_all(&out).unwrap();
            }
        });
        (Kicad::at(place), fake)
    }

    fn two_tracks() -> Fake {
        Fake {
            tracks: vec![("t1".into(), 200_000), ("t2".into(), 200_000)],
            ..Fake::default()
        }
    }

    #[test]
    fn widths_change_in_one_step_or_not_at_all() {
        let (kicad, fake) = start("w", two_tracks());
        assert_eq!(kicad.version().unwrap(), "10.0.6");
        let board = kicad.boards().unwrap().remove(0);
        assert_eq!(board.file, Path::new("/boards/b/b.kicad_pcb"));
        assert_eq!(kicad.text(&board).unwrap(), "(kicad_pcb)");

        let wide = |ids: &[&str]| -> Vec<(String, f64)> {
            ids.iter().map(|i| ((*i).to_string(), 0.65)).collect()
        };
        kicad
            .set_widths(&board, &wide(&["t1", "t2"]), "note")
            .unwrap();
        let widths = |fake: &Mutex<Fake>| -> Vec<u64> {
            fake.lock().unwrap().tracks.iter().map(|t| t.1).collect()
        };
        assert_eq!(widths(&fake), [650_000; 2]);
        assert_eq!(fake.lock().unwrap().asked.last().unwrap(), "how 1");

        // One of them is gone: nothing is touched.
        fake.lock().unwrap().asked.clear();
        let e = kicad
            .set_widths(&board, &wide(&["t1", "t9"]), "")
            .unwrap_err();
        assert!(e.to_string().contains("no longer on the board"), "{e}");
        assert_eq!(fake.lock().unwrap().asked, ["GetItemsById"]);

        // KiCad refuses the change: the step is dropped.
        fake.lock().unwrap().refuse = Some(("UpdateItems", 3));
        let e = kicad.set_widths(&board, &wide(&["t1"]), "").unwrap_err();
        assert_eq!(e, LiveError::Refused("not now".into()));
        assert_eq!(fake.lock().unwrap().asked.last().unwrap(), "how 2");
    }

    #[test]
    fn a_selection_goes_both_ways() {
        let (kicad, fake) = start("s", two_tracks());
        fake.lock().unwrap().selected = vec!["old".into()];
        let board = kicad.boards().unwrap().remove(0);
        let ids = ["t1".to_string(), "part".to_string()];
        assert_eq!(kicad.select(&board, &ids).unwrap(), 2);
        assert_eq!(fake.lock().unwrap().selected, ids);
        let picked = kicad.selected(&board).unwrap();
        assert_eq!(picked.ids, ids);
        assert_eq!(picked.nets, ["/SCK"]);
    }

    #[test]
    fn it_says_why_there_is_no_answer() {
        let nowhere = Kicad::at(std::env::temp_dir().join("pb-nobody.sock"));
        assert_eq!(nowhere.version(), Err(LiveError::NotThere));
        let (kicad, fake) = start("e", two_tracks());
        for (code, why) in [(7, LiveError::Busy), (4, LiveError::Busy)] {
            fake.lock().unwrap().refuse = Some(("GetVersion", code));
            assert_eq!(kicad.version(), Err(why));
        }
        fake.lock().unwrap().refuse = Some(("GetVersion", 5));
        assert!(matches!(kicad.version(), Err(LiveError::Refused(_))));
        // A dialog is open in it.
        fake.lock().unwrap().frozen = true;
        let began = std::time::Instant::now();
        assert_eq!(kicad.version(), Err(LiveError::Busy));
        assert!(began.elapsed() < PATIENCE * 2);
    }

    #[test]
    fn broken_messages_are_no_messages() {
        for bad in [
            &[0x0a, 0x05, 1][..],
            &[0x80],
            &[0x03],
            &[0x00, 1],
            &[0x0d, 1, 2],
        ] {
            assert!(read(bad).is_none(), "{bad:?}");
        }
        let huge = [0x0a, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f];
        assert!(read(&huge).is_none());
        let m = Message::new().number(1, u64::MAX).text(300, "x");
        let back = read(m.bytes()).unwrap();
        assert_eq!((back.value(1), back.text(300)), (u64::MAX, "x".to_string()));
    }
}
