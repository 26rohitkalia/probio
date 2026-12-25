//! The KiCad beside this window: judge the board as it is open there, show things in it, and follow
//! what is selected there.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use probio_kicad::live::{Kicad, LiveError, OpenBoard};
use probio_kicad::open_in_kicad;
use probio_sim::BoardCopper;
use serde::Serialize;
use tauri::{Manager, State};

use super::board::names_on_schematic;
use crate::state::{adopt_live_board, board_facts, AppRuntimeState, BoardFile, DesktopRuntime};

/// The board of the project, open in a KiCad that lets others work in it.
pub struct Opened {
    pub kicad: Kicad,
    pub board: OpenBoard,
    pub text: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Beside {
    /// The board is open in KiCad, and KiCad answers.
    linked: bool,
    /// It is open there, but KiCad's API is turned off.
    api_off: bool,
    /// The board is another one than before, and has to be drawn and judged again.
    changed: bool,
    /// It has changes that are not saved in KiCad yet.
    unsaved: bool,
    /// What is selected there.
    parts: Vec<String>,
    nets: Vec<String>,
}

fn board_path(rt: &Mutex<DesktopRuntime>) -> Option<PathBuf> {
    let rt = rt.lock().ok()?;
    BoardCopper::file_beside(rt.current_path.as_deref()?)
}

/// A board has a lock file while KiCad has it open.
fn is_open(path: &Path) -> bool {
    open_in_kicad([path]).is_some()
}

/// The open board, taken over as it is there. The flag says whether it is another one than before.
pub fn opened(rt: &Mutex<DesktopRuntime>) -> Result<Option<(Opened, bool)>, String> {
    let Some(path) = board_path(rt) else {
        return Ok(None);
    };
    let found = Kicad::with_board(&path).and_then(|(kicad, board)| {
        let text = kicad.text(&board)?;
        Ok(Opened { kicad, board, text })
    });
    match found {
        Ok(open) => {
            let changed = adopt_live_board(rt, Some(&open.text))?;
            Ok(Some((open, changed)))
        }
        // It is still there, with whatever was found the last time.
        Err(LiveError::Busy) => Err(LiveError::Busy.to_string()),
        Err(_) => Ok(None),
    }
}

/// Look at KiCad again. Asked for whenever this window gets the focus.
#[tauri::command]
pub async fn look_at_kicad(state: State<'_, AppRuntimeState>) -> Result<Beside, String> {
    let rt = std::sync::Arc::clone(&state.rt);
    tauri::async_runtime::spawn_blocking(move || {
        let seen = |rt: &Mutex<DesktopRuntime>| {
            let rt = rt.lock().ok()?;
            let file = rt.board_file.as_ref()?;
            let hash = file.as_saved()?.file.as_ref()?.1;
            Some((hash, file.is_unsaved()))
        };
        let Some(path) = board_path(&rt) else {
            return Ok(Beside::default());
        };
        let before = seen(&rt);
        let open = opened(&rt)?;
        let mut changed = match &open {
            Some((_, changed)) => *changed,
            None => adopt_live_board(&rt, None)?,
        };
        let _ = board_facts(&rt);
        let now = seen(&rt);
        // Saved in KiCad, or changed by another program.
        changed |= before.is_some() && before != now;
        let mut out = Beside {
            linked: open.is_some(),
            api_off: open.is_none() && is_open(&path),
            changed,
            unsaved: now.is_some_and(|n| n.1),
            ..Beside::default()
        };
        if let Some((open, _)) = open {
            let picked = open.kicad.selected(&open.board).unwrap_or_default();
            let rt = rt.lock().map_err(|_| "state lock poisoned")?;
            let copper = rt.board_file.as_ref().and_then(BoardFile::as_saved);
            if let (Some(copper), Some(doc)) = (copper, &rt.doc) {
                let board = &copper.layout;
                let parts = board.footprints.iter();
                out.parts = parts
                    .filter(|f| picked.ids.contains(&f.id))
                    .map(|f| f.reference.clone())
                    .collect();
                let names = names_on_schematic(doc, board);
                out.nets = picked
                    .nets
                    .iter()
                    .filter_map(|n| names[board.nets.iter().position(|own| own == n)?].clone())
                    .collect();
            }
        }
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Select parts, and all the tracks of nets, in the board that is open in KiCad.
#[tauri::command]
pub async fn show_in_kicad(
    parts: Vec<String>,
    nets: Vec<String>,
    state: State<'_, AppRuntimeState>,
) -> Result<usize, String> {
    let rt = std::sync::Arc::clone(&state.rt);
    tauri::async_runtime::spawn_blocking(move || {
        let path = board_path(&rt).ok_or("This project has no board")?;
        let copper = board_facts(&rt).copper.ok_or("The board can't be read")?;
        let board = &copper.layout;
        let names = {
            let rt = rt.lock().map_err(|_| "state lock poisoned")?;
            names_on_schematic(rt.doc.as_ref().ok_or("no schematic loaded")?, board)
        };
        let footprints = board.footprints.iter();
        let mut ids: Vec<String> = footprints
            .filter(|f| parts.contains(&f.reference))
            .map(|f| f.id.clone())
            .collect();
        for t in &board.tracks {
            let on = names[t.net].as_ref().is_some_and(|n| nets.contains(n));
            if let Some(id) = board.track_ids.get(t.source).filter(|_| on) {
                ids.push(id.clone());
            }
        }
        ids.retain(|id| !id.is_empty());
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            let what: Vec<String> = parts.into_iter().chain(nets).collect();
            return Err(format!("{} is not on the board yet", what.join(", ")));
        }
        let (kicad, open) = Kicad::with_board(&path).map_err(|e| match e {
            LiveError::NotThere if is_open(&path) => {
                "Turn on Preferences › Plugins › Enable KiCad API in KiCad, then open the board again"
                    .to_string()
            }
            LiveError::Busy => e.to_string(),
            _ => "Open the board in KiCad first".to_string(),
        })?;
        match kicad.select(&open, &ids).map_err(|e| e.to_string())? {
            0 => Err("KiCad doesn't find it. Save the board there first".to_string()),
            n => Ok(n),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The folders where the installed versions of KiCad look for buttons.
fn button_folders(documents: &Path) -> Vec<PathBuf> {
    let versions = std::fs::read_dir(documents).into_iter().flatten().flatten();
    versions
        .filter(|e| {
            let name = e.file_name();
            let major = name
                .to_str()
                .and_then(|n| n.split_once('.')?.0.parse().ok());
            major.is_some_and(|v: u32| v >= 8) && e.path().is_dir()
        })
        .map(|e| e.path().join("scripting").join("plugins"))
        .collect()
}

fn put_button(documents: &Path) -> Result<usize, String> {
    let folders = button_folders(documents);
    for folder in &folders {
        let put = |name: &str, content: &[u8]| std::fs::write(folder.join(name), content);
        std::fs::create_dir_all(folder)
            .and_then(|()| put("probio-kicad-toolbar-24.png", BUTTON_ICON))
            .and_then(|()| put("probio_companion.py", BUTTON))
            .map_err(|e| format!("{}: {e}", folder.display()))?;
    }
    Ok(folders.len())
}

const BUTTON: &[u8] =
    include_bytes!("../../../../../plugins/probio-kicad-plugin/plugins/probio_companion.py");
const BUTTON_ICON: &[u8] = include_bytes!(
    "../../../../../plugins/probio-kicad-plugin/plugins/probio-kicad-toolbar-24.png"
);

/// Put the "Open in Probio" button into KiCad's board editor.
#[tauri::command(async)]
pub fn add_kicad_button(app: tauri::AppHandle) -> Result<String, String> {
    let documents = if let Some(own) = std::env::var_os("KICAD_DOCUMENTS_HOME") {
        PathBuf::from(own)
    } else if cfg!(target_os = "linux") {
        let data = app.path().data_dir().map_err(|e| e.to_string())?;
        data.join("kicad")
    } else {
        let own = app.path().document_dir().map_err(|e| e.to_string())?;
        own.join("KiCad")
    };
    match put_button(&documents)? {
        0 => Err(format!(
            "No KiCad 8 or later was found in {}. Start KiCad once, then try again",
            documents.display()
        )),
        _ => Ok("Open in Probio is added to KiCad’s board editor. Restart KiCad to see it".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_button_goes_to_every_kicad_that_can_use_it() {
        let home = std::env::temp_dir().join(format!("pb-button-{}", std::process::id()));
        assert_eq!(put_button(&home), Ok(0));
        for version in ["7.0", "9.0", "10.0", "backup"] {
            std::fs::create_dir_all(home.join(version)).unwrap();
        }
        assert_eq!(put_button(&home), Ok(2));
        let at = |v: &str| home.join(v).join("scripting/plugins/probio_companion.py");
        assert!(at("9.0").is_file() && at("10.0").is_file() && !at("7.0").exists());
        std::fs::remove_dir_all(&home).unwrap();
    }
}
