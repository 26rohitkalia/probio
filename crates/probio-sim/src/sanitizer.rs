//! Strict SPICE deck security sanitizer (`NFR-SEC-01`, `NFR-SEC-02`).
//!
//! Defends against:
//! - Hostile directives (`.control`, `shell`, `sys`, `wrdata`, `write`, `source`, `compose`,
//!   `alias`, `echo >`, backtick command expansion, untrusted `pre_osdi`/`codemodel`/`osdi`)
//! - SPICE `+` line-continuation smuggling (`.\n+control`, `sh\n+ell`) and embedded newline
//!   injection via schematic properties or values
//! - Directory-escape `.include` / `.lib` paths (resolving `${KIPRJMOD}` & canonicalizing against
//!   explicitly authorized root directories).

use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::vendor::{Library, LibraryError, Shelf};

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SanitizeError {
    #[error("blocked hostile SPICE directive `{directive}` on logical line {line}")]
    HostileDirective { line: usize, directive: String },
    #[error("blocked shell/redirection/backtick syntax on logical line {line}: `{snippet}`")]
    ShellInjection { line: usize, snippet: String },
    #[error("blocked untrusted native module directive `{directive}` on logical line {line}")]
    UntrustedNativeModule { line: usize, directive: String },
    #[error("blocked path traversal in `{directive}` target `{target}` on logical line {line}")]
    PathTraversal {
        line: usize,
        directive: String,
        target: String,
    },
    #[error("model library: {0}")]
    Library(#[from] LibraryError),
}

/// Sanitization policy controlling optional trusted roots and native OSDI loading.
#[derive(Debug, Clone, Default)]
pub struct SanitizePolicy {
    /// Canonical root directories authorized for `.include` / `.lib` file references.
    pub allowed_roots: Vec<PathBuf>,
    /// Value of `${KIPRJMOD}` for KiCad variable expansion.
    pub project_dir: Option<PathBuf>,
    /// Explicit opt-in for trusted OpenVAF/OSDI native shared libraries.
    pub allow_osdi: bool,
}

impl SanitizePolicy {
    /// Whether a library may include this file. Without roots, only files of its own project count.
    #[must_use]
    pub fn may_read(&self, path: &Path) -> bool {
        let Ok(real) = path.canonicalize() else {
            return false;
        };
        if self.allowed_roots.is_empty() {
            let base = self
                .project_dir
                .clone()
                .unwrap_or_else(|| PathBuf::from("."));
            return base.canonicalize().is_ok_and(|b| real.starts_with(b));
        }
        self.allowed_roots
            .iter()
            .filter_map(|r| r.canonicalize().ok())
            .any(|root| real.starts_with(root))
    }
}

/// Unfold SPICE `+` continuation lines into `(line_no, emitted_statement, collapsed_inspect_statement)`.
///
/// Crucially:
/// - `emitted_statement` inserts a space when joining `+` continuation lines so multi-line vendor
///   `.model` / `.subckt` cards (`Is=14.34f\n+Bf=255.9`) are NEVER mangled into `Is=14.34fBf=255.9`!
/// - `collapsed_inspect_statement` joins without spaces so smuggling attacks like `.\n+control` or
///   `sh\n+ell` are still reconstructed and blocked!
fn unfold_logical_lines(raw_deck: &str) -> Vec<(usize, String, String)> {
    let mut logical: Vec<(usize, String, String)> = Vec::new();
    for (idx, raw_line) in raw_deck.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed_start = raw_line.trim_start();
        if let Some(rest) = trimmed_start.strip_prefix('+') {
            if let Some((_, emit_prev, inspect_prev)) = logical.last_mut() {
                if !emit_prev.ends_with(char::is_whitespace)
                    && !rest.starts_with(char::is_whitespace)
                {
                    emit_prev.push(' ');
                }
                emit_prev.push_str(rest);
                inspect_prev.push_str(rest);
                continue;
            }
        }
        logical.push((line_no, raw_line.to_string(), raw_line.to_string()));
    }
    logical
}

/// Sanitize a user-editable property or parameter value before interpolating it into a SPICE card.
/// Rejects embedded CR/LF/NUL/backticks and hostile shell redirects.
pub fn sanitize_spice_token(raw: &str) -> Result<String, SanitizeError> {
    if raw.contains('\n') || raw.contains('\r') || raw.contains('\0') {
        return Err(SanitizeError::ShellInjection {
            line: 0,
            snippet: "embedded newline or NUL in property".to_string(),
        });
    }
    if raw.contains('`') || raw.contains("$(") {
        return Err(SanitizeError::ShellInjection {
            line: 0,
            snippet: raw.to_string(),
        });
    }
    Ok(raw.trim().to_string())
}

/// Validate and sanitize an entire SPICE netlist deck prior to worker execution (`NFR-SEC-01`).
pub fn sanitize_spice_deck(
    raw_deck: &str,
    policy: &SanitizePolicy,
) -> Result<String, SanitizeError> {
    if raw_deck.contains('\0') {
        return Err(SanitizeError::ShellInjection {
            line: 1,
            snippet: "NUL byte in deck".to_string(),
        });
    }

    let logical_lines = unfold_logical_lines(raw_deck);
    let mut clean_lines = Vec::with_capacity(logical_lines.len());
    let mut shelf = Shelf::default();

    // Line 1 in SPICE is always the title line (unless empty), still disallow backticks
    for (idx, (line_no, stmt, inspect_stmt)) in logical_lines.into_iter().enumerate() {
        let trimmed = stmt.trim();
        let inspect_trimmed = inspect_stmt.trim();
        if idx == 0 {
            if trimmed.contains('`') {
                return Err(SanitizeError::ShellInjection {
                    line: line_no,
                    snippet: trimmed.to_string(),
                });
            }
            clean_lines.push(stmt);
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('*') {
            clean_lines.push(stmt);
            continue;
        }

        // Reject backticks & shell subshells anywhere in executable SPICE statements
        if trimmed.contains('`')
            || trimmed.contains("$(")
            || inspect_trimmed.contains('`')
            || inspect_trimmed.contains("$(")
        {
            return Err(SanitizeError::ShellInjection {
                line: line_no,
                snippet: trimmed.to_string(),
            });
        }

        let lower = inspect_trimmed.to_ascii_lowercase();
        let first_tok = lower
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_start_matches(';');

        // Also check collapsed-whitespace prefix to catch `. control` or `.  shell` or `.\n+control`
        let compact: String = lower.chars().filter(|c| !c.is_whitespace()).collect();
        for blocked in [
            ".control", ".endc", ".shell", ".sys", ".wrdata", ".write", ".source", ".compose",
            ".alias",
        ] {
            if first_tok == blocked || compact.starts_with(blocked) {
                return Err(SanitizeError::HostileDirective {
                    line: line_no,
                    directive: first_tok.to_string(),
                });
            }
        }

        // Bare interactive commands (outside .control) that must never appear in a batch deck
        if matches!(
            first_tok,
            "shell" | "sys" | "wrdata" | "write" | "source" | "compose" | "alias" | "quit" | "exit"
        ) {
            return Err(SanitizeError::HostileDirective {
                line: line_no,
                directive: first_tok.to_string(),
            });
        }

        // File-redirection injection (`echo foo > /tmp/pwned`)
        if first_tok == "echo" && (lower.contains('>') || lower.contains('|')) {
            return Err(SanitizeError::ShellInjection {
                line: line_no,
                snippet: trimmed.to_string(),
            });
        }

        // Native binary `dlopen` directives (`pre_osdi`, `osdi`, `codemodel`)
        let is_native_mod = matches!(
            first_tok,
            "pre_osdi" | ".pre_osdi" | "osdi" | ".osdi" | "codemodel" | ".codemodel"
        ) || compact.starts_with("pre_osdi")
            || compact.starts_with(".pre_osdi")
            || compact.starts_with("codemodel")
            || compact.starts_with(".codemodel");
        if is_native_mod && !policy.allow_osdi {
            return Err(SanitizeError::UntrustedNativeModule {
                line: line_no,
                directive: first_tok.to_string(),
            });
        }

        // Validate `.include` / `.lib` file paths (supporting quoted paths containing spaces!) (`NFR-SEC-02`)
        if matches!(first_tok, ".include" | ".inc" | ".lib") {
            let directive = trimmed.split_whitespace().next().unwrap_or(".include");
            let rest = trimmed[directive.len()..].trim();
            if let Some(target_clean) = extract_include_target(rest) {
                let expanded = expand_kicad_vars(&target_clean, policy.project_dir.as_deref());
                validate_include_path(line_no, directive, &expanded, policy)?;
                let mut section = None;
                if first_tok == ".lib" {
                    let after = if rest.starts_with('"') || rest.starts_with('\'') {
                        let q = rest.chars().next().unwrap_or('"');
                        rest[1..].find(q).map_or("", |end| rest[end + 2..].trim())
                    } else {
                        rest.split_once(char::is_whitespace)
                            .map_or("", |(_, tail)| tail.trim())
                    };
                    if !after.is_empty() {
                        section = Some(after.to_string());
                    }
                }
                // ngspice never opens the file itself: it would run the commands in it.
                let path = policy
                    .project_dir
                    .as_deref()
                    .map_or_else(|| PathBuf::from(&expanded), |dir| dir.join(&expanded));
                let may_read = |p: &Path| policy.may_read(p);
                shelf.add(Library::shared(&path, section.as_deref(), &may_read)?);
                continue;
            }
        }

        clean_lines.push(stmt);
    }

    if !shelf.is_empty() {
        let deck: Vec<&str> = clean_lines.iter().skip(1).map(String::as_str).collect();
        let lines = shelf.lines_for(&deck)?;
        let added = std::iter::once("* parts from libraries".to_string()).chain(lines);
        // What a library holds is checked like the rest of the deck.
        let text = added.collect::<Vec<_>>().join("\n");
        let checked = sanitize_spice_deck(&text, &SanitizePolicy::default())?;
        let end = clean_lines
            .iter()
            .rposition(|l| l.trim().eq_ignore_ascii_case(".end"))
            .unwrap_or(clean_lines.len());
        clean_lines.insert(end, checked);
    }
    Ok(clean_lines.join("\n"))
}

fn extract_include_target(rest: &str) -> Option<String> {
    if rest.is_empty() {
        return None;
    }
    if let Some(after_q) = rest.strip_prefix('"') {
        let end = after_q.find('"').unwrap_or(after_q.len());
        return Some(after_q[..end].to_string());
    }
    if let Some(after_q) = rest.strip_prefix('\'') {
        let end = after_q.find('\'').unwrap_or(after_q.len());
        return Some(after_q[..end].to_string());
    }
    rest.split_whitespace().next().map(ToString::to_string)
}

fn expand_kicad_vars(raw: &str, project_dir: Option<&Path>) -> String {
    let mut out = raw.to_string();
    if let Some(dir) = project_dir {
        out = out.replace("${KIPRJMOD}", &dir.to_string_lossy());
    }
    out
}

/// Whether a path names a place outside the project on any system: `/etc/x` is not "absolute" to
/// Windows, nor `C:\x` to the others, yet both leave the project where they are understood.
fn is_rooted(target: &str) -> bool {
    target.starts_with(['/', '\\']) || target.as_bytes().get(1) == Some(&b':')
}

fn validate_include_path(
    line: usize,
    directive: &str,
    target: &str,
    policy: &SanitizePolicy,
) -> Result<(), SanitizeError> {
    // Reject obvious parent traversal segments even if the file does not exist yet
    let path = Path::new(target);
    if target.contains("..") {
        return Err(SanitizeError::PathTraversal {
            line,
            directive: directive.to_string(),
            target: target.to_string(),
        });
    }
    if policy.allowed_roots.is_empty() {
        // When no roots are explicitly authorized, block all absolute paths outside project
        if is_rooted(target) {
            return Err(SanitizeError::PathTraversal {
                line,
                directive: directive.to_string(),
                target: target.to_string(),
            });
        }
        return Ok(());
    }
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else if let Some(base) = &policy.project_dir {
        base.join(path)
    } else {
        path.to_path_buf()
    };
    let canonical = resolved
        .canonicalize()
        .map_err(|_| SanitizeError::PathTraversal {
            line,
            directive: directive.to_string(),
            target: target.to_string(),
        })?;
    let permitted = policy
        .allowed_roots
        .iter()
        .filter_map(|r| r.canonicalize().ok())
        .any(|root| canonical.starts_with(root));
    if !permitted {
        return Err(SanitizeError::PathTraversal {
            line,
            directive: directive.to_string(),
            target: target.to_string(),
        });
    }
    Ok(())
}
