//! Property write-back for whole projects, where edited parts may live on any sheet.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::schematic::SchematicDocument;
use crate::sexpr::{
    apply_symbol_patches_in_memory, compute_contextual_diff, content_hash_fnv64,
    replace_with_backup, CstError, DiffLine, SymbolPatch, WriteBackOutcome,
};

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

/// Route each patch to the sheet file that holds its symbol and apply it in memory.
///
/// Fails without side effects if any sheet changed on disk since `doc` was loaded, or if copies of
/// one part (a sheet used several times is a single file) were given different values.
pub fn plan_project_patches(
    doc: &SchematicDocument,
    patches: &[SymbolPatch],
) -> Result<Vec<PlannedFile>, CstError> {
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
