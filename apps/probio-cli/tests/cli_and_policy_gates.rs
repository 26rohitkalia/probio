//! End-to-end CLI tests (`doctor`, `check`, `run`, `verify`, `export-html`, read-only `0555`
//! workspace resilience) AND automated **Layer 4 Architecture & Policy Gate Tests**!

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn probio_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_probio"))
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_rs_files(&p, out);
        } else if p.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(p);
        }
    }
}

#[test]
fn cli_doctor_runs_under_150ms_and_reports_environment() {
    // Warmup run (eliminates macOS first-exec Gatekeeper scan skew)
    let _ = Command::new(probio_bin())
        .args(["doctor", "--json"])
        .output();

    let t0 = Instant::now();
    let out = Command::new(probio_bin())
        .args(["doctor", "--json"])
        .output()
        .expect("run probio doctor");
    let elapsed_ms = t0.elapsed().as_millis();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("libngspice_path"));
    // Strict SRS `NFR-PERF-02` budget: `probio doctor` < 150 ms (typically ~10 ms!)
    assert!(
        elapsed_ms < 150,
        "probio doctor took {elapsed_ms} ms (> 150 ms NFR-PERF-02 budget)"
    );
}

/// The first thread gets 1 MB on Windows. Unix can be told to give no more either.
#[cfg(unix)]
#[test]
fn it_runs_with_the_small_stack_of_windows() {
    let out = Command::new("sh")
        .args(["-c", "ulimit -s 900 && \"$0\" doctor --json"])
        .arg(probio_bin())
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{error}");
}

#[test]
fn cli_end_to_end_on_real_kicad_project_and_readonly_0555_directory() {
    let real_sch = workspace_root().join("examples/rc-mosfet-test/rc-mosfet-test.kicad_sch");
    assert!(real_sch.exists(), "bundled KiCad 9 example must exist");

    // 1. Copy schematic + fresh probio.toml into a fresh temp dir (simulating `git clone` with NO `.probio/`)
    let dir = std::env::temp_dir().join(format!(
        "probio_cli_e2e_{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    let sch_copy = dir.join("rc-mosfet-test.kicad_sch");
    fs::copy(real_sch, &sch_copy).unwrap();
    let toml_path = dir.join("probio.toml");
    fs::write(
        &toml_path,
        r#"
schema_version = 1
notes_file = "probio-notes.md"

[[specs]]
name = "Output swings cleanly"
expression = "Vmax(vout)"
min = 0.5
max = 15.0
"#,
    )
    .unwrap();

    // Lock directory read-only (`0555`) to verify Probio NEVER fails on read-only workspaces (`SRS §3.9`)!
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o555));
    }

    // `probio run --json` against read-only dir
    let run_out = Command::new(probio_bin())
        .args(["run", sch_copy.to_str().unwrap(), "--stop", "1m", "--json"])
        .output()
        .expect("run probio run");
    assert!(
        run_out.status.success(),
        "probio run failed: {}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    assert!(String::from_utf8_lossy(&run_out.stdout).contains("traces"));

    // `probio verify --markdown` writes report to writable temp file while reading read-only project
    let md_out = std::env::temp_dir().join("probio_verify_report.md");
    let verify_out = Command::new(probio_bin())
        .args([
            "verify",
            sch_copy.to_str().unwrap(),
            "--markdown",
            md_out.to_str().unwrap(),
        ])
        .output()
        .expect("run probio verify");
    assert!(
        verify_out.status.success(),
        "probio verify failed: {}\n{}",
        String::from_utf8_lossy(&verify_out.stdout),
        String::from_utf8_lossy(&verify_out.stderr)
    );
    let md_text = fs::read_to_string(&md_out).unwrap();
    assert!(md_text.contains("PASS"));

    // `probio export-html` writes one file with the schematic and the run in it.
    let html_out = std::env::temp_dir().join("probio_review.html");
    let exp = Command::new(probio_bin())
        .args([
            "export-html",
            sch_copy.to_str().unwrap(),
            "--out",
            html_out.to_str().unwrap(),
        ])
        .output()
        .expect("run export-html");
    assert!(exp.status.success());
    let html_txt = fs::read_to_string(&html_out).unwrap();
    assert!(html_txt.contains("\"plot\":{"), "no waveforms in the file");
    assert!(
        html_txt.contains("\"reference\":\"R1\""),
        "no schematic in the file"
    );
    let folder = sch_copy.parent().unwrap().to_str().unwrap();
    assert!(!html_txt.contains(folder), "a folder is in the file");

    // Strict Hardware CI Gate: missing `--spec` MUST fail (never silent PASS!)
    let missing_spec = Command::new(probio_bin())
        .args([
            "verify",
            sch_copy.to_str().unwrap(),
            "--spec",
            "/nonexistent/missing_probio_spec.toml",
        ])
        .output()
        .expect("run verify missing spec");
    assert!(
        !missing_spec.status.success(),
        "probio verify MUST fail on missing explicit --spec file"
    );

    // Strict Hardware CI Gate: misspelled net in probio.toml MUST fail (never fall back to traces[0]!)
    let bad_spec_path = std::env::temp_dir().join("probio_typo_spec.toml");
    fs::write(
        &bad_spec_path,
        "schema_version = 1\n\n[[specs]]\nname = \"Typo net\"\nexpression = \"Vmax(totally_nonexistent_net_xyz)\"\nmin = 0.0\nmax = 100.0\n",
    )
    .unwrap();
    let typo_verify = Command::new(probio_bin())
        .args([
            "verify",
            sch_copy.to_str().unwrap(),
            "--spec",
            bad_spec_path.to_str().unwrap(),
        ])
        .output()
        .expect("run verify typo net");
    assert!(
        !typo_verify.status.success(),
        "probio verify MUST fail loudly when a spec net does not exist"
    );
    let _ = fs::remove_file(&bad_spec_path);

    // Cleanup
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o755));
    }
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_file(&md_out);
    let _ = fs::remove_file(&html_out);
}

/// One file can hold limits for several analyses; each is checked in its own, whatever the default.
#[test]
fn verify_runs_every_analysis_the_specs_ask_for() {
    let sch = workspace_root().join("examples/rc-mosfet-test/rc-mosfet-test.kicad_sch");
    let file = std::env::temp_dir().join(format!("probio_multi_spec_{}.toml", std::process::id()));
    let verify = |specs: &str| {
        fs::write(&file, format!("schema_version = 1\n{specs}")).unwrap();
        let out = Command::new(probio_bin())
            .arg("verify")
            .arg(&sch)
            .arg("--spec")
            .arg(&file)
            .output()
            .expect("run probio verify");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let spec = |analysis: &str, max: &str| {
        format!("\n[[specs]]\nname = \"{analysis}\"\nexpression = \"max(vout)\"\nmax = {max}\nanalysis = \"{analysis}\"\n")
    };

    let all = spec("tran", "1e6") + &spec("ac", "1e6") + &spec("op", "1e6");
    let (ok, out, err) = verify(&all);
    assert!(ok, "{out}{err}");
    assert_eq!(out.matches("**PASS**").count(), 3, "{out}");

    // A failing limit counts even though it is not about the default analysis.
    let (ok, out, _) = verify(&(spec("tran", "1e6") + &spec("ac", "-1.0")));
    assert!(!ok, "{out}");
    assert!(out.contains("**FAIL**"), "{out}");

    let (ok, _, err) = verify(&spec("trans", "1e6"));
    assert!(!ok);
    assert!(err.contains("unknown analysis"), "{err}");
    let _ = fs::remove_file(&file);
}

#[test]
fn changes_since_a_commit_name_what_got_worse_and_leave_the_repository_alone() {
    let top = std::env::temp_dir().join(format!("probio changes {}", std::process::id()));
    let _ = fs::remove_dir_all(&top);
    let project = top.join("hardware");
    fs::create_dir_all(&project).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&top)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let resistor = |name: &str, value: &str, y: u32| {
        format!(
            r#"(symbol (lib_id "Device:R") (at 100 {y} 0) (uuid "{name}")
                (property "Reference" "{name}") (property "Value" "{value}"))"#
        )
    };
    let board = |lower: &str| {
        format!(
            r#"(kicad_sch (version 20231120) (lib_symbols
              (symbol "power:GND" (power) (symbol "GND_1_1" (pin power_in line (at 0 0 90) (length 0) (name "GND") (number "1"))))
              (symbol "power:+5V" (power) (symbol "+5V_1_1" (pin power_in line (at 0 0 90) (length 0) (name "+5V") (number "1"))))
              (symbol "Device:R" (symbol "R_1_1"
                (pin passive line (at 0 3.81 270) (length 1.27) (name "~") (number "1"))
                (pin passive line (at 0 -3.81 90) (length 1.27) (name "~") (number "2")))))
            (symbol (lib_id "power:+5V") (at 100 46.19 0) (uuid "p1") (property "Reference" "\#PWR01") (property "Value" "+5V"))
            (symbol (lib_id "power:GND") (at 100 73.81 0) (uuid "p2") (property "Reference" "\#PWR02") (property "Value" "GND"))
            {} {}
            (wire (pts (xy 100 53.81) (xy 100 66.19)))
            (label "SENSE-" (at 100 60 0)))"#,
            resistor("R1", "10k", 50),
            resistor("R2", lower, 70),
        )
        .replace("\\#", "#")
    };
    let sheet = project.join("board.kicad_sch");
    fs::write(&sheet, board("10k")).unwrap();
    fs::write(
        project.join("probio.toml"),
        "[[specs]]\nname = \"Sense\"\nexpression = \"V(SENSE-)\"\nmax = 2.6\n",
    )
    .unwrap();
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "first"]);
    let run = |args: &[&str]| {
        let out = Command::new(probio_bin())
            .arg("changes")
            .arg(&project)
            .args(args)
            .output()
            .expect("run probio changes");
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned()
                + &String::from_utf8_lossy(&out.stderr),
        )
    };
    let (code, same) = run(&[]);
    assert!(
        code == Some(0) && same.contains("Nothing changed"),
        "{same}"
    );

    fs::write(&sheet, board("30k")).unwrap();
    let (code, text) = run(&[]);
    assert_eq!(code, Some(1), "{text}");
    assert!(text.contains("1 limit no longer met"), "{text}");
    assert!(text.contains("R2: 10k → 30k"), "{text}");
    assert!(
        text.contains("| SENSE- | 2.5") && text.contains("| 3.75"),
        "{text}"
    );
    // Between two commits, whatever the working copy holds.
    git(&["commit", "-qam", "second"]);
    fs::write(&sheet, "not a schematic").unwrap();
    let (code, text) = run(&["--from", "HEAD~1", "--to", "HEAD"]);
    assert!(code == Some(1) && text.contains("R2: 10k → 30k"), "{text}");
    assert_eq!(
        git(&["status", "--porcelain"]).trim(),
        "M hardware/board.kicad_sch"
    );
    let (code, text) = run(&["--from=--help"]);
    assert!(
        code == Some(2) && text.contains("git doesn't know"),
        "{text}"
    );
    let _ = fs::remove_dir_all(&top);
}

#[test]
fn layer4_architecture_crate_isolation_double_precision_and_trademark_gates() {
    let root = workspace_root();

    // 1. Crate boundary isolation (`ADR-0001`):
    //    `probio-core` MUST NOT depend on `probio-kicad`, `probio-sim`, `probio-app-core`, or `tauri`.
    let core_toml = fs::read_to_string(root.join("crates/probio-core/Cargo.toml")).unwrap();
    for forbidden in ["probio-kicad", "probio-sim", "probio-app-core", "tauri"] {
        assert!(
            !core_toml.contains(forbidden),
            "ARCH GATE VIOLATION: probio-core must not depend on `{forbidden}`"
        );
    }

    // 2. Double-Precision Invariant (`NFR-ACC-01`):
    //    Zero `f32` usage inside electrical math / KiCad / SPICE simulation crates!
    for crate_dir in [
        "crates/probio-core/src",
        "crates/probio-kicad/src",
        "crates/probio-sim/src",
    ] {
        let mut files = Vec::new();
        collect_rs_files(&root.join(crate_dir), &mut files);
        assert!(!files.is_empty());
        for f in files {
            let src = fs::read_to_string(&f).unwrap();
            let has_f32_type = src
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|tok| tok == "f32");
            assert!(
                !has_f32_type,
                "PRECISION GATE VIOLATION: `f32` found in electrical crate `{}`",
                f.display()
            );
        }
    }

    // 3. Brand & Legal Hygiene Gate: zero commercial competitor trademarks in tracked docs/crates!
    let forbidden_terms = [
        "altium",
        "ltspice",
        "pspice",
        "multisim",
        "cadence",
        "orcad",
        "keysight",
        "quilter",
        "betterspice",
        "easyeda",
        "falstad",
    ];
    for scan_dir in ["docs", "crates", "apps"] {
        let mut stack = vec![root.join(scan_dir)];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    if p.file_name().and_then(|n| n.to_str()) != Some("target") {
                        stack.push(p);
                    }
                } else if matches!(
                    p.extension().and_then(|e| e.to_str()),
                    Some("rs" | "md" | "toml" | "html" | "css" | "js")
                ) {
                    // Skip this test file itself since it lists the forbidden words to check against
                    if p.file_name().and_then(|n| n.to_str()) == Some("cli_and_policy_gates.rs") {
                        continue;
                    }
                    let txt = fs::read_to_string(&p)
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    for term in forbidden_terms {
                        assert!(
                            !txt.contains(term),
                            "TRADEMARK GATE VIOLATION: found `{term}` in `{}`",
                            p.display()
                        );
                    }
                }
            }
        }
    }

    // 4. Zero-Idle-CPU UI Policy Gate (`NFR-PERF-01`):
    //    Forbid continuous `setInterval` loops in `apps/probio-desktop/ui`.
    //    Bounded, self-terminating on-demand `requestAnimationFrame` transitions MUST always pair
    //    with `cancelAnimationFrame` / explicit termination so idle CPU stays strictly 0.0%!
    let ui_dir = root.join("apps/probio-desktop/ui");
    if ui_dir.is_dir() {
        for entry in fs::read_dir(&ui_dir).unwrap().flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("js") {
                let txt = fs::read_to_string(&p).unwrap_or_default();
                assert!(
                    !txt.contains("setInterval("),
                    "IDLE CPU GATE VIOLATION: continuous setInterval found in `{}`",
                    p.display()
                );
                if txt.contains("requestAnimationFrame(") {
                    assert!(
                        txt.contains("cancelAnimationFrame("),
                        "IDLE CPU GATE VIOLATION: rAF without cancelAnimationFrame guard in `{}`",
                        p.display()
                    );
                }
            }
        }
    }

    // 5. Zero-Dummy-Proxy Policy Gate:
    //    Forbid analytical/formula proxies inside `apps/probio-desktop/src-tauri/src/main.rs`
    //    so EVERY desktop instrument MUST execute through real `libngspice`!
    let desktop_main = fs::read_to_string(root.join("apps/probio-desktop/src-tauri/src/main.rs"))
        .expect("read desktop main.rs");
    for forbidden_proxy in [
        "simulate_electro_thermal_tj(",
        "run_pvt_corner_matrix(",
        "run_monte_carlo(",
        "run_tornado_sensitivity(",
        "r_est",
        "0.22 * (vov",
    ] {
        assert!(
            !desktop_main.contains(forbidden_proxy),
            "NO-DUMMY-PROXY GATE VIOLATION: found `{forbidden_proxy}` in desktop main.rs"
        );
    }

    // 6. Project-Agnostic UI Gate:
    //    Forbid hardcoded demo shortcuts (`'PULSE 5V'`, `=== 'V1'`, `=== 'vout'`, `'libngspice-44'`)
    //    from ever returning to `apps/probio-desktop/ui/`.
    if ui_dir.is_dir() {
        for entry in fs::read_dir(&ui_dir).unwrap().flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("js") {
                let txt = fs::read_to_string(&p).unwrap_or_default();
                for forbidden_shortcut in
                    ["'PULSE 5V'", "=== 'V1'", "=== 'vout'", "'libngspice-44'"]
                {
                    assert!(
                        !txt.contains(forbidden_shortcut),
                        "PROJECT-AGNOSTIC UI GATE VIOLATION: found `{forbidden_shortcut}` in `{}`",
                        p.display()
                    );
                }
            }
        }
    }
}

#[test]
fn cli_mcp_server_end_to_end_stdio_and_path_traversal_guard() {
    use std::io::Write;
    use std::process::Stdio;

    let root = workspace_root();
    let examples_dir = root.join("examples");
    let real_sch = examples_dir.join("rc-mosfet-test/rc-mosfet-test.kicad_sch");
    assert!(real_sch.exists());
    let orig_bytes = fs::read(&real_sch).unwrap();

    let mut child = Command::new(probio_bin())
        .args(["mcp", "--workspace", examples_dir.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn probio mcp");

    {
        let stdin = child.stdin.as_mut().expect("mcp stdin");
        let requests = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"inspect_schematic","arguments":{"project":"rc-mosfet-test/rc-mosfet-test.kicad_sch"}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"run_simulation","arguments":{"project":"rc-mosfet-test/rc-mosfet-test.kicad_sch","analysis":"tran","stop":"1m","overrides":{"R1":"2.2k"}}}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"propose_kicad_patch","arguments":{"project":"rc-mosfet-test/rc-mosfet-test.kicad_sch","patches":[{"reference":"R1","property":"Value","new_value":"4.7k"}]}}}"#,
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"design_calculator","arguments":{"kind":"voltage_divider","params":{"v_in":12,"v_out":3.3,"r_total":20000}}}}"#,
            r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"inspect_schematic","arguments":{"project":"../Cargo.toml"}}}"#,
        ];
        for req in requests {
            writeln!(stdin, "{req}").unwrap();
        }
        stdin.flush().unwrap();
    }

    let out = child.wait_with_output().expect("wait probio mcp");
    assert!(
        out.status.success(),
        "probio mcp exited with error: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<serde_json::Value> = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("valid JSON-RPC response"))
        .collect();
    assert_eq!(lines.len(), 7, "expected 7 JSON-RPC responses");

    // 1. initialize
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "probio-mcp");
    // 2. tools/list has them all
    let tools = lines[1]["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(tools.len(), 18, "{names:?}");
    for name in [
        "review_design",
        "analyze_copper",
        "analyze_switching",
        "analyze_supply",
        "analyze_heat",
        "analyze_impedance",
        "analyze_pairs",
        "analyze_crosstalk",
        "analyze_emissions",
    ] {
        assert!(names.contains(&name), "{name}");
    }
    // 3. inspect_schematic succeeded on real KiCad 9 schematic
    assert_eq!(lines[2]["result"]["isError"], false);
    assert!(
        lines[2]["result"]["structuredContent"]["component_count"]
            .as_u64()
            .unwrap()
            >= 4
    );
    // 4. run_simulation executed real libngspice
    assert_eq!(lines[3]["result"]["isError"], false);
    assert!(
        lines[3]["result"]["structuredContent"]["point_count"]
            .as_u64()
            .unwrap()
            >= 20
    );
    // 5. propose_kicad_patch returned diff and NEVER modified disk!
    assert_eq!(lines[4]["result"]["isError"], false);
    assert_eq!(
        lines[4]["result"]["structuredContent"]["written_to_disk"],
        false
    );
    assert_eq!(fs::read(&real_sch).unwrap(), orig_bytes);
    // 6. design_calculator returned tight E24 divider
    assert_eq!(lines[5]["result"]["isError"], false);
    let v_act = lines[5]["result"]["structuredContent"]["v_out_actual"]
        .as_f64()
        .unwrap();
    assert!((v_act - 3.3).abs() < 0.05);
    // 7. Path-traversal escape MUST be blocked!
    assert_eq!(lines[6]["result"]["isError"], true);
    assert!(lines[6]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("access denied"));
}

/// What the MCP server says to each of these.
fn ask_mcp(workspace: &Path, requests: &[Value]) -> Vec<Value> {
    use std::io::Write;
    let mut child = Command::new(probio_bin())
        .args(["mcp", "--workspace", workspace.to_str().unwrap()])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for r in requests {
        // A string is sent as it is, so that it may be no JSON at all.
        let line = r.as_str().map_or_else(|| r.to_string(), str::to_string);
        writeln!(stdin, "{line}").unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[allow(clippy::needless_pass_by_value)]
fn mcp_call(tool: &str, arguments: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": tool, "arguments": arguments } })
}

#[test]
fn mcp_serves_old_and_new_clients() {
    let key = "io.modelcontextprotocol/protocolVersion";
    let ask = |method: &str, params: Value| json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let said = ask_mcp(
        &workspace_root().join("examples"),
        &[
            ask("initialize", json!({ "protocolVersion": "2025-06-18" })),
            ask("initialize", json!({ "protocolVersion": "1999-01-01" })),
            ask("server/discover", json!({ "_meta": { key: "2026-07-28" } })),
            ask("tools/list", json!({ "_meta": { key: "2026-07-28" } })),
            ask("tools/list", json!({ "_meta": { key: "1900-01-01" } })),
            ask("tools/list", json!({})),
            json!("this is { no json"),
            json!([ask("ping", json!({})), { "jsonrpc": "2.0", "method": "notifications/initialized" }]),
            json!({ "jsonrpc": "2.0", "method": "notifications/cancelled" }),
            json!({ "jsonrpc": "2.0", "id": 9, "result": {} }),
            json!({ "jsonrpc": "2.0", "id": 9 }),
            ask("no/such", json!({})),
            mcp_call("no_such_tool", json!({})),
        ],
    );
    assert_eq!(said.len(), 11, "{said:#?}");
    assert_eq!(said[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(said[1]["result"]["protocolVersion"], "2025-11-25");
    let found = &said[2]["result"];
    assert_eq!(found["supportedVersions"][0], "2026-07-28");
    assert_eq!(found["resultType"], "complete");
    assert!(found["instructions"]
        .as_str()
        .unwrap()
        .contains("probio.toml"));
    assert_eq!(said[3]["result"]["resultType"], "complete");
    assert_eq!(said[4]["error"]["code"], -32022);
    assert_eq!(said[4]["error"]["data"]["requested"], "1900-01-01");
    // Older clients are told nothing they don't know.
    assert!(said[5]["result"].get("resultType").is_none());
    assert_eq!(said[6]["error"]["code"], -32700);
    assert_eq!(said[7].as_array().unwrap().len(), 1);
    assert_eq!(said[8]["error"]["code"], -32600);
    assert_eq!(said[9]["error"]["code"], -32601);
    assert_eq!(said[10]["error"]["code"], -32602);
    for tool in said[5]["result"]["tools"].as_array().unwrap() {
        assert!(tool["title"].is_string(), "{tool}");
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    }
}

#[test]
fn mcp_never_answers_another_question_than_the_one_asked() {
    let dir = workspace_root().join("examples");
    let project = "rc-mosfet-test/rc-mosfet-test.kicad_sch";
    let refused = [
        (
            mcp_call(
                "run_simulation",
                json!({ "project": project, "overrides": { "R99": "1k" } }),
            ),
            "no part `R99`",
        ),
        (
            mcp_call(
                "run_simulation",
                json!({ "project": project, "bypasses": { "R1": "MAYBE" } }),
            ),
            "one of OPEN, SHORT",
        ),
        (
            mcp_call(
                "run_simulation",
                json!({ "project": project, "stopp": "1m" }),
            ),
            "can't have `stopp`",
        ),
        (
            mcp_call(
                "run_simulation",
                json!({ "project": project, "nets": ["NOPE"] }),
            ),
            "nothing called `NOPE`",
        ),
        (
            mcp_call("inspect_schematic", json!({ "project": "nope" })),
            "Projects in the workspace: ",
        ),
        (
            mcp_call(
                "inspect_schematic",
                json!({ "project": project, "net": "NOPE" }),
            ),
            "no net `NOPE`",
        ),
        (
            mcp_call(
                "design_calculator",
                json!({ "kind": "buck_converter", "params": { "v_in": 12 } }),
            ),
            "needs `v_out`",
        ),
        (
            mcp_call(
                "design_calculator",
                json!({ "kind": "pcb_trace", "params": { "current_a": 1, "v_in": 5 } }),
            ),
            "doesn't use `v_in`",
        ),
        (
            mcp_call(
                "analyze_crosstalk",
                json!({ "project": project, "limit_v": -1 }),
            ),
            "more than 0",
        ),
    ];
    let asked: Vec<Value> = refused.iter().map(|(r, _)| r.clone()).collect();
    for (said, (_, why)) in ask_mcp(&dir, &asked).iter().zip(&refused) {
        assert_eq!(said["result"]["isError"], true, "{said}");
        let text = said["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(why), "{why}: {text}");
    }

    // The folder of a single project needs no name, and a number is as good as its text.
    let one = dir.join("rc-mosfet-test");
    let said = ask_mcp(
        &one,
        &[
            mcp_call("inspect_schematic", json!({})),
            mcp_call("inspect_schematic", json!({ "part": "R1" })),
            mcp_call("inspect_schematic", json!({ "matching": "r1" })),
            mcp_call(
                "run_simulation",
                json!({ "analysis": "OP", "overrides": { "R1": 4700 } }),
            ),
        ],
    );
    let whole = &said[0]["result"]["structuredContent"];
    let around = &said[1]["result"]["structuredContent"];
    assert_eq!(around["component_count"], 1);
    let pins = |of: &Value| -> usize {
        let nets = of["nets"].as_object().unwrap().values();
        nets.map(|p| p.as_array().unwrap().len()).sum()
    };
    assert!(pins(around) > 0 && pins(around) < pins(whole), "{around}");
    let text = around["nets"].to_string();
    assert!(text.contains("R1.1") && text.contains("R1.2"), "{text}");
    let matching = &said[2]["result"]["structuredContent"];
    let found = matching["components"].as_array().unwrap();
    assert!(found.iter().any(|c| c["reference"] == "R1"), "{matching}");
    assert!(matching["component_count"].as_u64() < whole["component_count"].as_u64());
    let run = &said[3]["result"];
    assert_eq!(run["isError"], false, "{run}");
    let signals = run["structuredContent"]["signals"].as_object().unwrap();
    assert!(signals.values().all(|s| s["value"].is_number()));
}

#[test]
fn mcp_gives_waveforms_when_asked() {
    let one = workspace_root().join("examples/rc-mosfet-test");
    let inspect = ask_mcp(&one, &[mcp_call("inspect_schematic", json!({}))]);
    let nets = &inspect[0]["result"]["structuredContent"]["nets"];
    let net = nets
        .as_object()
        .unwrap()
        .keys()
        .find(|n| *n != "0")
        .unwrap();
    let said = ask_mcp(
        &one,
        &[mcp_call(
            "run_simulation",
            json!({ "stop": "1m", "nets": [net, "I(R1)"], "points": 50 }),
        )],
    );
    let found = &said[0]["result"]["structuredContent"];
    assert_eq!(found["signals"].as_object().unwrap().len(), 2, "{found}");
    let waves = &found["waveforms"];
    for of in [&waves["x"], &waves["y"][net.as_str()], &waves["y"]["I(R1)"]] {
        assert_eq!(of.as_array().unwrap().len(), 50);
    }
}

#[test]
fn a_bare_file_name_means_the_folder_one_is_in() {
    let dir = std::env::temp_dir().join(format!("probio-bare-name-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let board = r#"(kicad_sch (version 20231120)
      (lib_symbols (symbol "MCU:RP2040" (symbol "RP2040_1_1"
        (pin bidirectional line (at 0 0 0) (length 2.54) (name "GPIO0") (number "2"))
        (pin power_in line (at 0 10 0) (length 2.54) (name "GND") (number "57")))))
      (symbol (lib_id "MCU:RP2040") (at 50 50 0) (unit 1) (uuid "a")
        (property "Reference" "U1") (property "Value" "RP2040")
        (property "Sim.Firmware" "blink.hex"))
      (global_label "led" (at 50 50 0) (uuid "b"))
      (global_label "GND" (at 50 40 0) (uuid "c")))"#;
    fs::write(dir.join("board.kicad_sch"), board).unwrap();
    fs::write(dir.join("blink.hex"), ":00000001FF\n").unwrap();
    let out = Command::new(probio_bin())
        .current_dir(&dir)
        .args(["review", "board.kicad_sch"])
        .output()
        .unwrap();
    let said = [out.stdout, out.stderr].concat();
    let said = String::from_utf8_lossy(&said);
    assert!(said.contains("U1") && !said.contains("outside"), "{said}");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_finding_that_the_project_accepts_is_listed_apart() {
    let dir = std::env::temp_dir().join(format!("probio-accepted-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/rc-mosfet-test");
    for end in ["kicad_sch", "kicad_pcb"] {
        let name = format!("rc-mosfet-test.{end}");
        fs::copy(example.join(&name), dir.join(&name)).unwrap();
    }
    let review = || -> Value {
        let out = Command::new(probio_bin())
            .current_dir(&dir)
            .args(["review", "rc-mosfet-test.kicad_sch", "--layout", "--json"])
            .output()
            .unwrap();
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let open = |all: &Value| -> Vec<Value> {
        let areas = all["layout"].as_array().unwrap().iter();
        areas
            .flat_map(|a| a["judged"].as_array().unwrap().clone())
            .filter(|j| j["verdict"] != "good")
            .collect()
    };
    let before = review();
    let found = open(&before);
    let first = found.first().expect("a finding in the layout");
    let of = |key: &str| first[key].as_str().unwrap().replace('"', "\\\"");
    let source = match first["area"].as_str().unwrap() {
        "supplies" => "Supply Impedance",
        "switching" => "Switching Loop",
        "heat" => "Board Temperature",
        "emissions" => "Radiated Emissions",
        "crosstalk" => "Crosstalk",
        _ => "Differential Pairs",
    };
    let table = format!(
        "[[accepted]]\nsource = \"{source}\"\nheadline = \"{}\"\nbecause = \"{}\"\nverdict = \"{}\"\nreason = \"Known.\"\n",
        of("headline"), of("because"), of("verdict"),
    );
    fs::write(dir.join("probio.toml"), table).unwrap();
    let after = review();
    assert_eq!(open(&after).len(), found.len() - 1, "{after:#}");
    assert_eq!(after["accepted"][0]["reason"], "Known.");
    fs::remove_dir_all(&dir).unwrap();
}
