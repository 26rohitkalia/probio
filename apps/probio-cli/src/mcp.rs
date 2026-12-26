//! Pure-Rust, Offline-First Local Model Context Protocol (MCP) Server (`FR-DSP-09`).
//!
//! Runs via `probio mcp [--workspace <dir>]` over JSON-RPC 2.0 stdio with zero Node.js,
//! zero cloud network calls, and strict canonicalized workspace path confinement. Clients that open
//! with `initialize` and those that state the version with every request (2026-07-28) are both served.

use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

mod calls;
mod schema;
mod tools;

/// The version that is stated with every request.
const STATELESS: &str = "2026-07-28";
/// Those that are agreed on with `initialize`, newest first.
const WITH_HANDSHAKE: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
/// No request is anywhere near this long.
const LONGEST_MESSAGE: u64 = 16 << 20;

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const UNSUPPORTED_VERSION: i64 = -32022;

/// What a model has to know before it picks a tool.
const INSTRUCTIONS: &str = "Probio simulates and evaluates KiCad designs: the schematic in ngspice and the board from its real copper. \
Start with review_design to review a whole design, or inspect_schematic to learn what is on it; run_simulation gives voltages and currents, and the analyze_ tools answer one question about the .kicad_pcb each. \
`project` may be left out if the workspace holds one project. \
Answers have a verdict, a headline, because (the evidence) and todo or fixes, each fix solved again for its effect. \
Tell the user what is assumed (`assumed`, `notes`, parts_not_simulated_as_themselves, `skipped`) along with the verdict: an answer covers only what was checked. \
`cut_short` names lists that were too long to show whole: ask for the rest by net or part. \
What the user knows about nets, parts or the board belongs in probio.toml next to the project, where every tool reads it: \
[[assumptions]] with net = \"SCK\" or part = \"U3\" (neither for the whole board), figures such as hertz, volts, rise_seconds, ohms, watts, carries, cable_file (Touchstone file of the cable at the far end of a pair), ibis_file (of a part), driven_by and driver_model (of a net), memory_kind and memory_rate (of a memory), air_c, and note = where it is from. \
Nothing here writes to a file. propose_kicad_patch returns a diff for the user to apply.";

/// Canonicalize `requested` and enforce that it stays strictly inside `workspace_root`.
pub fn resolve_scoped_path(workspace_root: &Path, requested: &str) -> Result<PathBuf, String> {
    let canon_root = fs::canonicalize(workspace_root)
        .map_err(|e| format!("invalid workspace root `{}`: {e}", workspace_root.display()))?;
    let candidate = {
        let p = PathBuf::from(requested);
        if p.is_absolute() {
            p
        } else {
            canon_root.join(p)
        }
    };
    let canon_target = fs::canonicalize(&candidate)
        .map_err(|e| format!("path `{}` could not be resolved: {e}", candidate.display()))?;
    if !canon_target.starts_with(&canon_root) {
        return Err(format!(
            "access denied: `{}` escapes authorized workspace `{}`",
            canon_target.display(),
            canon_root.display()
        ));
    }
    Ok(canon_target)
}

/// Run the local MCP server loop reading JSON-RPC 2.0 lines from `stdin` and writing to `stdout`.
pub fn serve_stdio(workspace_root: &Path) -> Result<(), String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    serve_streams(workspace_root, &mut reader, &mut writer)
}

/// Transport-agnostic JSON-RPC 2.0 MCP handler (directly unit-testable with in-memory buffers!).
/// Nothing that a client sends ends it, short of closing the stream.
pub fn serve_streams<R: BufRead, W: Write>(
    workspace_root: &Path,
    reader: &mut R,
    writer: &mut W,
) -> Result<(), String> {
    while let Some(message) = next_message(reader)? {
        let answer = match message {
            Err(why) => Some(failure(&Value::Null, PARSE_ERROR, &why)),
            Ok(text) if text.trim().is_empty() => None,
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(message) => answer(workspace_root, &message),
                Err(e) => Some(failure(
                    &Value::Null,
                    PARSE_ERROR,
                    &format!("parse error: {e}"),
                )),
            },
        };
        if let Some(answer) = answer {
            writeln!(writer, "{answer}").map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// The next message, on a line of its own or behind `Content-Length` headers. None at the end.
fn next_message<R: BufRead>(reader: &mut R) -> Result<Option<Result<String, String>>, String> {
    let Some(line) = next_line(reader)? else {
        return Ok(None);
    };
    let length = line.split_once(':').and_then(|(key, value)| {
        key.trim()
            .eq_ignore_ascii_case("content-length")
            .then(|| value.trim().to_string())
    });
    let Some(length) = length else {
        return Ok(Some(Ok(line)));
    };
    while next_line(reader)?.is_some_and(|l| !l.trim().is_empty()) {}
    let Ok(length) = length.parse::<u64>() else {
        return Ok(Some(Err("the Content-Length is not a number".into())));
    };
    let mut body = Vec::new();
    let mut framed = reader.by_ref().take(length);
    if length > LONGEST_MESSAGE {
        io::copy(&mut framed, &mut io::sink()).map_err(|e| e.to_string())?;
        return Ok(Some(Err("the message is too long".into())));
    }
    framed.read_to_end(&mut body).map_err(|e| e.to_string())?;
    Ok(Some(Ok(String::from_utf8_lossy(&body).into_owned())))
}

fn next_line<R: BufRead>(reader: &mut R) -> Result<Option<String>, String> {
    let mut line = Vec::new();
    let n = reader
        .read_until(b'\n', &mut line)
        .map_err(|e| e.to_string())?;
    Ok((n > 0).then(|| String::from_utf8_lossy(&line).into_owned()))
}

/// Answer a message, or several in one list, as clients of 2025-03-26 may send them.
fn answer(workspace_root: &Path, message: &Value) -> Option<Value> {
    match message.as_array() {
        Some(all) if !all.is_empty() => {
            let answers: Vec<Value> = all
                .iter()
                .filter_map(|m| handle_rpc_request(workspace_root, m))
                .collect();
            (!answers.is_empty()).then_some(Value::Array(answers))
        }
        _ => handle_rpc_request(workspace_root, message),
    }
}

fn failure(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// Handle a single JSON-RPC 2.0 MCP request; returns `None` for notifications without an `id`.
#[must_use]
pub fn handle_rpc_request(workspace_root: &Path, req: &Value) -> Option<Value> {
    let Some(method) = req.get("method").and_then(Value::as_str) else {
        // An answer to something that was never asked is dropped, anything else is a mistake.
        let is_answer = req.get("result").is_some() || req.get("error").is_some();
        let id = req.get("id").unwrap_or(&Value::Null);
        return (!is_answer).then(|| failure(id, INVALID_REQUEST, "this is not a request"));
    };
    let id = req.get("id")?;
    if method.starts_with("notifications/") {
        return None;
    }
    let params = req.get("params").unwrap_or(&Value::Null);
    let stated = params["_meta"][VERSION_KEY].as_str();
    if let Some(version) = stated.filter(|v| *v != STATELESS) {
        let mut refused = failure(id, UNSUPPORTED_VERSION, "Unsupported protocol version");
        refused["error"]["data"] = json!({ "supported": versions(), "requested": version });
        return Some(refused);
    }

    let mut result = match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str();
            let agreed = asked.filter(|v| WITH_HANDSHAKE.contains(v));
            json!({
                "protocolVersion": agreed.unwrap_or(WITH_HANDSHAKE[0]),
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": about(),
                "instructions": INSTRUCTIONS,
            })
        }
        "server/discover" => json!({
            "supportedVersions": versions(),
            "capabilities": { "tools": {} },
            "_meta": { "io.modelcontextprotocol/serverInfo": about() },
            "instructions": INSTRUCTIONS,
            "ttlMs": 3_600_000,
            "cacheScope": "public",
        }),
        "ping" => json!({}),
        "tools/list" => {
            let mut list = json!({ "tools": tools::definitions() });
            if stated.is_some() {
                list["ttlMs"] = json!(3_600_000);
                list["cacheScope"] = json!("public");
            }
            list
        }
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            let all = tools::definitions();
            let known = all.as_array().into_iter().flatten();
            let Some(tool) = known.into_iter().find(|t| t["name"] == name) else {
                let why = format!("Unknown tool: {name}");
                return Some(failure(id, INVALID_PARAMS, &why));
            };
            call(workspace_root, tool, name, &params["arguments"])
        }
        other => {
            let why = format!("method not found: `{other}`");
            return Some(failure(id, METHOD_NOT_FOUND, &why));
        }
    };
    if stated.is_some() || method == "server/discover" {
        result["resultType"] = json!("complete");
    }
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn versions() -> Vec<&'static str> {
    let mut all = vec![STATELESS];
    all.extend(WITH_HANDSHAKE);
    all
}

fn about() -> Value {
    json!({ "name": "probio-mcp", "title": "Probio", "version": env!("CARGO_PKG_VERSION") })
}

/// Longest answer. Clients refuse or cut what is over some 25,000 tokens, and names and numbers take
/// a token for every two or three letters.
const MOST_BYTES: usize = 48_000;

/// Call a tool. What goes wrong is told as its result, where a model can read it and try again.
fn call(workspace_root: &Path, tool: &Value, name: &str, arguments: &Value) -> Value {
    let found = schema::checked(&tool["inputSchema"], arguments).and_then(|args| {
        catch_unwind(AssertUnwindSafe(|| {
            let mut found = calls::call(workspace_root, name, &args)?;
            calls::side_effects(workspace_root, name, &args, &mut found)?;
            Ok(found)
        }))
        .unwrap_or_else(|_| {
            Err(format!(
                "{name} failed inside Probio. This is a bug in Probio, not in the design"
            ))
        })
    });
    match found {
        Ok(mut data) => {
            schema::tidy(&mut data);
            schema::cut_short(&mut data, MOST_BYTES);
            json!({
                "content": [{ "type": "text", "text": data.to_string() }],
                "structuredContent": data,
                "isError": false
            })
        }
        Err(why) => json!({ "content": [{ "type": "text", "text": why }], "isError": true }),
    }
}
