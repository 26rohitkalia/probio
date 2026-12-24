//! Sheets saved as KiCad design blocks.

use std::path::{Path, PathBuf};

use probio_kicad::design_block::{
    block_libraries, kicad_settings_folder, save_block, BlockError, BlockLibrary, SavedBlock,
};
use serde::Serialize;
use tauri::State;

use crate::state::AppRuntimeState;

#[derive(Debug, Serialize)]
pub struct BlockLibraries {
    known: Vec<BlockLibrary>,
    /// Where a new library goes, for someone who has none.
    new: Option<PathBuf>,
}

#[tauri::command]
pub fn design_block_libraries() -> BlockLibraries {
    let documents = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| Path::new(&h).join("Documents/KiCad/Probio.kicad_blocks"));
    let mut known = kicad_settings_folder().map_or_else(Vec::new, |f| block_libraries(&f));
    known.retain(|l| !std::fs::metadata(&l.folder).is_ok_and(|m| m.permissions().readonly()));
    let new = documents.filter(|d| known.iter().all(|l| l.folder != *d));
    BlockLibraries { known, new }
}

/// `None`: the library has a block with this name, and `replace` was not set.
#[tauri::command]
pub fn save_design_block(
    library: PathBuf,
    name: String,
    description: String,
    sheet: String,
    replace: bool,
    state: State<'_, AppRuntimeState>,
) -> Result<Option<SavedBlock>, String> {
    let rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    if rt.current_path.is_none() {
        return Err("Open a KiCad project first. A built-in circuit has no file to save.".into());
    }
    let doc = rt.doc.as_ref().ok_or("No schematic is open")?;
    match save_block(
        &library,
        &name,
        &description,
        doc,
        &sheet,
        &rt.limits,
        replace,
    ) {
        Ok(saved) => Ok(Some(saved)),
        Err(BlockError::Exists(_)) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}
