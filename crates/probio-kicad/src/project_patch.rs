//! Property write-back for whole projects, where edited parts may live on any sheet.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::schematic::SchematicDocument;
use crate::sexpr::{
    apply_symbol_patches_in_memory, compute_contextual_diff, content_hash_fnv64,
    replace_with_backup, CstError, DiffLine, SymbolPatch, WriteBackOutcome,
};
use crate::sim_fields::params_with_value;

/// One sheet file with its edits applied in memory. Nothing is on disk yet.
#[derive(Debug, Clone)]
pub struct PlannedFile {
    pub path: PathBuf,
    pub old_text: String,
    pub new_text: String,
    pub diff: Vec<DiffLine>,
}

impl SymbolPatch {
    fn symbol_uuid(&self) -> &str {
        match self {
            Self::SetProperty { symbol_uuid, .. } | Self::SetExcludeFromSim { symbol_uuid, .. } => {
                symbol_uuid
            }
        }
    }
}

/// `patches` with each one repeated for the other units of its chip. KiCad stores a value on every unit
/// and expects them to agree.
#[must_use]
pub fn patches_for_whole_parts(
    doc: &SchematicDocument,
    patches: &[SymbolPatch],
) -> Vec<SymbolPatch> {
    let mut patches = patches.to_vec();
    for patch in &mut patches {
        let SymbolPatch::SetProperty {
            symbol_uuid,
            property_name,
            new_value,
        } = patch
        else {
            continue;
        };
        // KiCad simulates `Sim.Params` when a part keeps its value there, whatever its value field says.
        if property_name == "Value" {
            let comp = doc.components.iter().find(|c| c.uuid == *symbol_uuid);
            if let Some(params) = comp.and_then(|c| params_with_value(c, new_value)) {
                *property_name = "Sim.Params".to_string();
                *new_value = params;
            }
        }
    }
    let mut all = patches.clone();
    for patch in &patches {
        let units = doc
            .components
            .iter()
            .filter(|c| c.uuid == patch.symbol_uuid())
            .flat_map(|c| doc.units_of(c.id));
        for id in units {
            let uuid = &doc.components[id.0 as usize].uuid;
            let mut copy = patch.clone();
            match &mut copy {
                SymbolPatch::SetProperty { symbol_uuid, .. }
                | SymbolPatch::SetExcludeFromSim { symbol_uuid, .. } => {
                    symbol_uuid.clone_from(uuid);
                }
            }
            if !all.contains(&copy) {
                all.push(copy);
            }
        }
    }
    all
}

/// The first of `sheets` KiCad has open. KiCad keeps a lock file beside a schematic while it is open,
/// and leaves it behind if it crashes.
#[must_use]
pub fn open_in_kicad<'a>(sheets: impl IntoIterator<Item = &'a Path>) -> Option<&'a Path> {
    sheets.into_iter().find(|sheet| {
        sheet.file_name().is_some_and(|name| {
            sheet
                .with_file_name(format!("~{}.lck", name.to_string_lossy()))
                .exists()
        })
    })
}

/// Route each patch to the sheet file that holds its symbol and apply it in memory.
///
/// Fails without side effects if any sheet changed on disk since `doc` was loaded, or if copies of
/// one part (a sheet used several times is a single file) were given different values.
pub fn plan_project_patches(
    doc: &SchematicDocument,
    patches: &[SymbolPatch],
) -> Result<Vec<PlannedFile>, CstError> {
    let patches = &patches_for_whole_parts(doc, patches);
    let mut by_file: Vec<(PathBuf, Vec<SymbolPatch>)> = Vec::new();
    let mut seen: HashMap<(&str, &str), &str> = HashMap::new();
    for patch in patches {
        if let SymbolPatch::SetProperty {
            symbol_uuid,
            property_name,
            new_value,
        } = patch
        {
            if let Some(first) = seen.insert((symbol_uuid, property_name), new_value) {
                if first != new_value {
                    return Err(CstError::ConflictingInstances {
                        property: property_name.clone(),
                        first: first.to_string(),
                        second: new_value.clone(),
                    });
                }
                continue;
            }
        }
        let file = doc
            .components
            .iter()
            .find(|c| c.uuid == patch.symbol_uuid())
            .map(|c| c.source_file.clone())
            .ok_or_else(|| CstError::SymbolNotFound(patch.symbol_uuid().to_string()))?;
        match by_file.iter_mut().find(|(path, _)| *path == file) {
            Some((_, list)) => list.push(patch.clone()),
            None => by_file.push((file, vec![patch.clone()])),
        }
    }

    by_file
        .into_iter()
        .map(|(path, list)| {
            let bytes = fs::read(&path)?;
            if doc.file_hashes.get(&path) != Some(&content_hash_fnv64(&bytes)) {
                return Err(CstError::StaleFileHash(path.display().to_string()));
            }
            let old_text =
                String::from_utf8(bytes).map_err(|e| CstError::ValidationFailed(e.to_string()))?;
            let new_text = apply_symbol_patches_in_memory(&old_text, &list)?;
            Ok(PlannedFile {
                diff: compute_contextual_diff(&old_text, &new_text, 3),
                path,
                old_text,
                new_text,
            })
        })
        .collect()
}

/// Write every planned sheet, each with a backup. If one fails, the sheets already written are put
/// back, so a project is never left half-synced.
pub fn write_project_patches(
    project_root: &Path,
    plan: &[PlannedFile],
) -> Result<Vec<WriteBackOutcome>, CstError> {
    let mut done = Vec::with_capacity(plan.len());
    for (i, file) in plan.iter().enumerate() {
        match replace_with_backup(&file.path, project_root, &file.old_text, &file.new_text) {
            Ok(outcome) => done.push(outcome),
            Err(e) => {
                for written in &plan[..i] {
                    let _ = fs::write(&written.path, &written.old_text);
                }
                return Err(e);
            }
        }
    }
    Ok(done)
}
