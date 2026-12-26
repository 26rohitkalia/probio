//! Span-preserving S-expression Concrete Syntax Tree (CST) parser, surgical KiCad `.kicad_sch`
//! patcher (handling both `(property ...)` allow-list entries and the boolean
//! `(exclude_from_sim yes|no)` symbol node), pre-write hash check, `.probio/backups/` backup,
//! same-directory atomic replace, and minimal ±3-line unified diff generation.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Exact byte span inside an original `.kicad_sch` buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByteSpan {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Error)]
pub enum CstError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("malformed S-expression at byte {offset}: {message}")]
    Parse { offset: usize, message: String },
    #[error("symbol with uuid `{0}` not found in schematic")]
    SymbolNotFound(String),
    #[error("property `{0}` is not in the KiCad simulation write-back allow-list")]
    DisallowedProperty(String),
    #[error(
        "external modification detected on `{0}` (file hash changed; refresh diff before writing)"
    )]
    StaleFileHash(String),
    #[error("the same part is used on several sheets and was given different values for `{property}`: `{first}` and `{second}`")]
    ConflictingInstances {
        property: String,
        first: String,
        second: String,
    },
    #[error("round-trip validation failed after patch: {0}")]
    ValidationFailed(String),
}

/// Canonical KiCad 8/9/10+ `(property ...)` allow-list (`FR-KICAD-04`, `ADR-0004`).
pub const ALLOWED_WRITEBACK_PROPERTIES: &[&str] = &[
    "Value",
    "Tolerance",
    "Power_Rating",
    "Sim.Library",
    "Sim.Name",
    "Sim.Device",
    "Sim.Pins",
    "Sim.Params",
    "Sim.Firmware",
];

/// Span-preserving S-expression node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SexP {
    Atom {
        value: String,
        quoted: bool,
        span: ByteSpan,
    },
    List {
        items: Vec<SexP>,
        span: ByteSpan,
    },
}

impl SexP {
    #[must_use]
    pub const fn span(&self) -> ByteSpan {
        match self {
            Self::Atom { span, .. } | Self::List { span, .. } => *span,
        }
    }

    #[must_use]
    pub fn as_atom(&self) -> Option<&str> {
        match self {
            Self::Atom { value, .. } => Some(value.as_str()),
            Self::List { .. } => None,
        }
    }

    #[must_use]
    pub fn as_list(&self) -> Option<&[SexP]> {
        match self {
            Self::List { items, .. } => Some(items.as_slice()),
            Self::Atom { .. } => None,
        }
    }

    /// Head atom of a list node, e.g., `"symbol"`, `"property"`, `"wire"`.
    #[must_use]
    pub fn head(&self) -> Option<&str> {
        self.as_list()?.first()?.as_atom()
    }

    /// Find first child list whose head matches `tag`.
    #[must_use]
    pub fn find_child(&self, tag: &str) -> Option<&SexP> {
        self.as_list()?.iter().find(|n| n.head() == Some(tag))
    }

    /// Iterator over child lists whose head matches `tag`.
    pub fn children_with_head<'a>(&'a self, tag: &'a str) -> impl Iterator<Item = &'a SexP> {
        self.as_list()
            .into_iter()
            .flatten()
            .filter(move |n| n.head() == Some(tag))
    }

    /// Parse numeric `f64` from child index `idx`.
    #[must_use]
    pub fn f64_at(&self, idx: usize) -> Option<f64> {
        self.as_list()?.get(idx)?.as_atom()?.parse::<f64>().ok()
    }
}

/// Parse an S-expression document preserving exact byte spans for every node.
pub fn parse_sexpr(src: &str) -> Result<SexP, CstError> {
    let bytes = src.as_bytes();
    let mut pos = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        3 // skip UTF-8 BOM without mutating original source buffer
    } else {
        0
    };
    skip_ws_and_comments(bytes, &mut pos);
    if pos >= bytes.len() {
        return Err(CstError::Parse {
            offset: pos,
            message: "empty S-expression".to_string(),
        });
    }
    parse_node(src, &mut pos)
}

fn skip_ws_and_comments(bytes: &[u8], pos: &mut usize) {
    while *pos < bytes.len() {
        let b = bytes[*pos];
        if b.is_ascii_whitespace() {
            *pos += 1;
        } else if b == b';' {
            // Note: `#` is NOT a KiCad S-expression comment delimiter (unquoted `#FLG01` / `#PWR01` atoms start with `#`).
            while *pos < bytes.len() && bytes[*pos] != b'\n' {
                *pos += 1;
            }
        } else {
            break;
        }
    }
}

fn parse_node(src: &str, pos: &mut usize) -> Result<SexP, CstError> {
    let bytes = src.as_bytes();
    skip_ws_and_comments(bytes, pos);
    if *pos >= bytes.len() {
        return Err(CstError::Parse {
            offset: *pos,
            message: "unexpected EOF".to_string(),
        });
    }
    let start = *pos;
    if bytes[*pos] == b'(' {
        *pos += 1;
        let mut items = Vec::new();
        loop {
            skip_ws_and_comments(bytes, pos);
            if *pos >= bytes.len() {
                return Err(CstError::Parse {
                    offset: start,
                    message: "unclosed `(`".to_string(),
                });
            }
            if bytes[*pos] == b')' {
                *pos += 1;
                return Ok(SexP::List {
                    items,
                    span: ByteSpan { start, end: *pos },
                });
            }
            items.push(parse_node(src, pos)?);
        }
    } else if bytes[*pos] == b'"' {
        *pos += 1;
        let mut val = String::new();
        while *pos < bytes.len() {
            let b = bytes[*pos];
            if b == b'\\' && *pos + 1 < bytes.len() {
                let next = bytes[*pos + 1];
                match next {
                    b'n' => val.push('\n'),
                    b'r' => val.push('\r'),
                    b't' => val.push('\t'),
                    b'"' => val.push('"'),
                    b'\\' => val.push('\\'),
                    other => val.push(other as char),
                }
                *pos += 2;
            } else if b == b'"' {
                *pos += 1;
                return Ok(SexP::Atom {
                    value: val,
                    quoted: true,
                    span: ByteSpan { start, end: *pos },
                });
            } else {
                let ch = src[*pos..].chars().next().ok_or(CstError::Parse {
                    offset: *pos,
                    message: "invalid UTF-8".to_string(),
                })?;
                val.push(ch);
                *pos += ch.len_utf8();
            }
        }
        Err(CstError::Parse {
            offset: start,
            message: "unterminated string literal".to_string(),
        })
    } else {
        while *pos < bytes.len()
            && !bytes[*pos].is_ascii_whitespace()
            && bytes[*pos] != b'('
            && bytes[*pos] != b')'
        {
            *pos += 1;
        }
        Ok(SexP::Atom {
            value: src[start..*pos].to_string(),
            quoted: false,
            span: ByteSpan { start, end: *pos },
        })
    }
}

/// Escape a string safely for KiCad quoted S-expression atoms.
#[must_use]
pub fn escape_sexpr_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// Deterministic 64-bit FNV-1a content hash for pre-write staleness checks.
#[must_use]
pub fn content_hash_fnv64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// A surgical write-back patch targeting one symbol UUID in `.kicad_sch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SymbolPatch {
    SetProperty {
        symbol_uuid: String,
        property_name: String,
        new_value: String,
    },
    SetExcludeFromSim {
        symbol_uuid: String,
        exclude: bool,
    },
}

/// Apply one or more surgical patches to an in-memory `.kicad_sch` string while preserving
/// every single unmodified byte (`CRLF`, BOM, whitespace, indentation, comments).
pub fn apply_symbol_patches_in_memory(
    src: &str,
    patches: &[SymbolPatch],
) -> Result<String, CstError> {
    let line_ending = if src.contains("\r\n") { "\r\n" } else { "\n" };
    let mut current = src.to_string();

    for patch in patches {
        let root = parse_sexpr(&current)?;
        match patch {
            SymbolPatch::SetProperty {
                symbol_uuid,
                property_name,
                new_value,
            } => {
                if !ALLOWED_WRITEBACK_PROPERTIES.contains(&property_name.as_str()) {
                    return Err(CstError::DisallowedProperty(property_name.clone()));
                }
                let sym = find_placed_symbol_by_uuid(&root, symbol_uuid)
                    .ok_or_else(|| CstError::SymbolNotFound(symbol_uuid.clone()))?;
                let escaped = escape_sexpr_string(new_value);

                // Replace existing (property "<name>" "<old>" ...) value span if present
                let existing = sym.children_with_head("property").find(|p| {
                    p.as_list()
                        .and_then(|items| items.get(1))
                        .and_then(SexP::as_atom)
                        == Some(property_name.as_str())
                });

                if let Some(prop_node) = existing {
                    let val_span = prop_node
                        .as_list()
                        .and_then(|items| items.get(2))
                        .map(SexP::span)
                        .ok_or_else(|| CstError::Parse {
                            offset: prop_node.span().start,
                            message: "malformed property node".to_string(),
                        })?;
                    current.replace_range(val_span.start..val_span.end, &escaped);
                } else {
                    // Insert cleanly indented hidden property at the start of the closing `)` line
                    let insert_at = closing_paren_line_insert_pos(&current, sym);
                    let indent = detect_child_indent(&current, sym);
                    let snippet = format!(
                        "{indent}(property {} {} (at 0 0 0) (effects (font (size 1.27 1.27)) (hide yes))){line_ending}",
                        escape_sexpr_string(property_name),
                        escaped
                    );
                    current.insert_str(insert_at, &snippet);
                }
            }
            SymbolPatch::SetExcludeFromSim {
                symbol_uuid,
                exclude,
            } => {
                let sym = find_placed_symbol_by_uuid(&root, symbol_uuid)
                    .ok_or_else(|| CstError::SymbolNotFound(symbol_uuid.clone()))?;
                let flag_val = if *exclude { "yes" } else { "no" };
                if let Some(node) = sym.find_child("exclude_from_sim") {
                    let val_span = node
                        .as_list()
                        .and_then(|items| items.get(1))
                        .map(SexP::span)
                        .ok_or_else(|| CstError::Parse {
                            offset: node.span().start,
                            message: "malformed exclude_from_sim node".to_string(),
                        })?;
                    current.replace_range(val_span.start..val_span.end, flag_val);
                } else {
                    let insert_at = closing_paren_line_insert_pos(&current, sym);
                    let indent = detect_child_indent(&current, sym);
                    let snippet = format!("{indent}(exclude_from_sim {flag_val}){line_ending}");
                    current.insert_str(insert_at, &snippet);
                }
            }
        }
    }

    // Mandatory round-trip parse verification before ever touching disk
    parse_sexpr(&current).map_err(|e| CstError::ValidationFailed(e.to_string()))?;
    Ok(current)
}

fn find_placed_symbol_by_uuid<'a>(root: &'a SexP, uuid: &str) -> Option<&'a SexP> {
    root.children_with_head("symbol").find(|sym| {
        sym.find_child("uuid")
            .and_then(SexP::as_list)
            .and_then(|items| items.get(1))
            .and_then(SexP::as_atom)
            == Some(uuid)
    })
}

fn closing_paren_line_insert_pos(src: &str, sym: &SexP) -> usize {
    let close_pos = sym.span().end.saturating_sub(1);
    let line_start = src[..close_pos].rfind('\n').map_or(0, |idx| idx + 1);
    // If the closing `)` sits on its own indented line (`\t)`), insert BEFORE its indentation so `\t)` stays intact!
    if src[line_start..close_pos]
        .chars()
        .all(|c| c == ' ' || c == '\t')
    {
        line_start
    } else {
        close_pos
    }
}

fn detect_child_indent(src: &str, sym: &SexP) -> String {
    if let Some(first_prop) = sym.find_child("property") {
        let start = first_prop.span().start;
        let line_start = src[..start].rfind('\n').map_or(0, |idx| idx + 1);
        let prefix = &src[line_start..start];
        if prefix.chars().all(char::is_whitespace) && !prefix.is_empty() {
            return prefix.to_string();
        }
    }
    "\t\t".to_string()
}

/// Minimal contextual ±3-line diff hunk for the `Plane 4` KiCad Diff & Sync Gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub line_no: usize,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffLineKind {
    Context,
    Removed,
    Added,
}

#[must_use]
pub fn compute_contextual_diff(old_src: &str, new_src: &str, context: usize) -> Vec<DiffLine> {
    let old_lines: Vec<&str> = old_src.lines().collect();
    let new_lines: Vec<&str> = new_src.lines().collect();

    // Trim identical prefix & suffix so LCS stays O(delta^2) even on huge `.kicad_sch` files
    let mut prefix = 0_usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0_usize;
    while suffix + prefix < old_lines.len()
        && suffix + prefix < new_lines.len()
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_mid = &old_lines[prefix..old_lines.len() - suffix];
    let new_mid = &new_lines[prefix..new_lines.len() - suffix];
    if old_mid.is_empty() && new_mid.is_empty() {
        return Vec::new();
    }

    // Build unified edit script via LCS on the changed middle region
    let mut ops: Vec<(DiffLineKind, usize, &str)> = Vec::new();
    for (idx, &line) in old_lines[..prefix].iter().enumerate() {
        ops.push((DiffLineKind::Context, idx + 1, line));
    }

    let m = old_mid.len();
    let n = new_mid.len();
    if m * n <= 250_000 {
        let mut dp = vec![vec![0_u32; n + 1]; m + 1];
        for i in (0..m).rev() {
            for j in (0..n).rev() {
                dp[i][j] = if old_mid[i] == new_mid[j] {
                    dp[i + 1][j + 1] + 1
                } else {
                    dp[i + 1][j].max(dp[i][j + 1])
                };
            }
        }
        let (mut i, mut j) = (0_usize, 0_usize);
        while i < m && j < n {
            if old_mid[i] == new_mid[j] {
                ops.push((DiffLineKind::Context, prefix + j + 1, new_mid[j]));
                i += 1;
                j += 1;
            } else if dp[i + 1][j] >= dp[i][j + 1] {
                ops.push((DiffLineKind::Removed, prefix + i + 1, old_mid[i]));
                i += 1;
            } else {
                ops.push((DiffLineKind::Added, prefix + j + 1, new_mid[j]));
                j += 1;
            }
        }
        while i < m {
            ops.push((DiffLineKind::Removed, prefix + i + 1, old_mid[i]));
            i += 1;
        }
        while j < n {
            ops.push((DiffLineKind::Added, prefix + j + 1, new_mid[j]));
            j += 1;
        }
    } else {
        for (i, &l) in old_mid.iter().enumerate() {
            ops.push((DiffLineKind::Removed, prefix + i + 1, l));
        }
        for (j, &l) in new_mid.iter().enumerate() {
            ops.push((DiffLineKind::Added, prefix + j + 1, l));
        }
    }

    let suf_start_new = new_lines.len() - suffix;
    for (k, &line) in new_lines[suf_start_new..].iter().enumerate() {
        ops.push((DiffLineKind::Context, suf_start_new + k + 1, line));
    }

    // Filter to lines within `context` of any Added/Removed op
    let total = ops.len();
    let mut keep = vec![false; total];
    for (idx, (kind, _, _)) in ops.iter().enumerate() {
        if *kind != DiffLineKind::Context {
            let lo = idx.saturating_sub(context);
            let hi = (idx + context).min(total.saturating_sub(1));
            for flag in &mut keep[lo..=hi] {
                *flag = true;
            }
        }
    }

    ops.into_iter()
        .enumerate()
        .filter(|(idx, _)| keep[*idx])
        .map(|(_, (kind, line_no, text))| DiffLine {
            kind,
            line_no,
            text: text.to_string(),
        })
        .collect()
}

/// Result of an atomic surgical write-back to disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteBackOutcome {
    pub backup_path: PathBuf,
    pub new_hash: u64,
    pub diff: Vec<DiffLine>,
}

/// Safely apply surgical patches to a `.kicad_sch` file on disk (`FR-KICAD-04`, `ADR-0003`):
/// 1. Verify current file hash matches `expected_hash` (staleness guard).
/// 2. Save timestamped backup under `<project_dir>/.probio/backups/`.
/// 3. Write patched text to a temp file in the **same directory** (avoiding `EXDEV`), preserving
///    Unix permissions, and atomically rename over target.
pub fn write_symbol_patches_atomic(
    sch_path: &Path,
    project_root: &Path,
    expected_hash: u64,
    patches: &[SymbolPatch],
) -> Result<WriteBackOutcome, CstError> {
    let raw_bytes = fs::read(sch_path)?;
    let actual_hash = content_hash_fnv64(&raw_bytes);
    if actual_hash != expected_hash {
        return Err(CstError::StaleFileHash(sch_path.display().to_string()));
    }
    let old_text =
        String::from_utf8(raw_bytes).map_err(|e| CstError::ValidationFailed(e.to_string()))?;
    let new_text = apply_symbol_patches_in_memory(&old_text, patches)?;
    replace_with_backup(sch_path, project_root, &old_text, &new_text)
}

/// Back up `old_text`, then atomically replace the file with `new_text`.
pub(crate) fn replace_with_backup(
    sch_path: &Path,
    project_root: &Path,
    old_text: &str,
    new_text: &str,
) -> Result<WriteBackOutcome, CstError> {
    let diff = compute_contextual_diff(old_text, new_text, 3);
    let backup_path = save_with_backup(sch_path, project_root, old_text, new_text)?;
    Ok(WriteBackOutcome {
        backup_path,
        new_hash: content_hash_fnv64(new_text.as_bytes()),
        diff,
    })
}

/// Replace a file, with a copy of what it was in `.probio/backups`. Gives the path of the copy.
/// Write a file of a project that may not be there yet. What was in it is kept in `.probio/backups/`.
pub fn save_text(file: &Path, old_text: Option<&str>, new_text: &str) -> Result<(), CstError> {
    match old_text {
        Some(old) => {
            let folder = file.parent().unwrap_or_else(|| Path::new("."));
            save_with_backup(file, folder, old, new_text).map(drop)
        }
        None => Ok(fs::write(file, new_text)?),
    }
}

pub(crate) fn save_with_backup(
    sch_path: &Path,
    project_root: &Path,
    old_text: &str,
    new_text: &str,
) -> Result<PathBuf, CstError> {
    // Save backup strictly inside `.probio/backups/` so we never dirty user Git working trees
    let backup_dir = project_root.join(".probio").join("backups");
    fs::create_dir_all(&backup_dir)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let file_stem = sch_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("schematic.kicad_sch");
    let backup_path = backup_dir.join(format!("{file_stem}.{stamp}.bak"));
    fs::write(&backup_path, old_text.as_bytes())?;

    // Same-directory atomic temp file preserving permissions
    let parent = sch_path.parent().unwrap_or_else(|| Path::new("."));
    let tmp_path = parent.join(format!(".{file_stem}.{stamp}.probio.tmp"));
    let orig_perms = fs::metadata(sch_path)?.permissions();
    fs::write(&tmp_path, new_text.as_bytes())?;
    let _ = fs::set_permissions(&tmp_path, orig_perms);
    fs::rename(&tmp_path, sch_path)?;
    Ok(backup_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_SCH: &str = "(kicad_sch (version 20231120) (generator \"eeschema\")\r\n\t; keep comment verbatim\r\n\t(symbol (lib_id \"Device:R\") (at 100 50 0)\r\n\t\t(exclude_from_sim no)\r\n\t\t(uuid \"11111111-2222-3333-4444-555555555555\")\r\n\t\t(property \"Reference\" \"R1\" (at 102 48 0))\r\n\t\t(property \"Value\" \"10k\" (at 102 52 0))\r\n\t)\r\n)\r\n";

    #[test]
    fn surgical_patch_preserves_crlf_comments_and_exact_surrounding_bytes() {
        let patched = apply_symbol_patches_in_memory(
            SAMPLE_SCH,
            &[
                SymbolPatch::SetProperty {
                    symbol_uuid: "11111111-2222-3333-4444-555555555555".to_string(),
                    property_name: "Value".to_string(),
                    new_value: "4.7k".to_string(),
                },
                SymbolPatch::SetExcludeFromSim {
                    symbol_uuid: "11111111-2222-3333-4444-555555555555".to_string(),
                    exclude: true,
                },
                SymbolPatch::SetProperty {
                    symbol_uuid: "11111111-2222-3333-4444-555555555555".to_string(),
                    property_name: "Tolerance".to_string(),
                    new_value: "1%".to_string(),
                },
            ],
        )
        .unwrap();

        assert!(patched.contains("\r\n\t; keep comment verbatim\r\n"));
        assert!(patched.contains("(property \"Value\" \"4.7k\""));
        assert!(patched.contains("(exclude_from_sim yes)"));
        assert!(patched.contains("(property \"Tolerance\" \"1%\""));
        assert!(!patched.contains("(property \"exclude_from_sim\""));

        // Disallowed property rejected
        let err = apply_symbol_patches_in_memory(
            SAMPLE_SCH,
            &[SymbolPatch::SetProperty {
                symbol_uuid: "11111111-2222-3333-4444-555555555555".to_string(),
                property_name: "Sim.Model".to_string(),
                new_value: "bad".to_string(),
            }],
        );
        assert!(matches!(err, Err(CstError::DisallowedProperty(_))));
    }

    #[test]
    fn atomic_write_creates_backup_in_dot_probio_and_detects_stale_hash() {
        let dir = std::env::temp_dir().join(format!(
            "probio_cst_test_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let sch = dir.join("test.kicad_sch");
        fs::write(&sch, SAMPLE_SCH).unwrap();
        let h0 = content_hash_fnv64(SAMPLE_SCH.as_bytes());

        // Stale hash rejected cleanly
        let stale = write_symbol_patches_atomic(&sch, &dir, h0 ^ 1, &[]);
        assert!(matches!(stale, Err(CstError::StaleFileHash(_))));

        // Valid write succeeds and puts backup strictly inside .probio/backups/
        let outcome = write_symbol_patches_atomic(
            &sch,
            &dir,
            h0,
            &[SymbolPatch::SetProperty {
                symbol_uuid: "11111111-2222-3333-4444-555555555555".to_string(),
                property_name: "Value".to_string(),
                new_value: "22k".to_string(),
            }],
        )
        .unwrap();
        assert!(outcome
            .backup_path
            .starts_with(dir.join(".probio").join("backups")));
        assert!(outcome.backup_path.exists());
        assert!(fs::read_to_string(&sch).unwrap().contains("\"22k\""));
        let _ = fs::remove_dir_all(&dir);
    }
}
