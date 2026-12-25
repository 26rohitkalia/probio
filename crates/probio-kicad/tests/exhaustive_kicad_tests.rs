//! Exhaustive integration, security, real KiCad 9 schematic, and `< 0.1 ms` spatial-index
//! performance tests for `probio-kicad`.

use std::fs;
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use probio_core::ComponentId;
use probio_kicad::{
    apply_symbol_patches_in_memory, audit_component_parameters, compute_contextual_diff,
    content_hash_fnv64, extract_pcb_parasitics, find_curated_model, harvest_ratings,
    load_hierarchical_schematic, parse_kicad_sch_str, parse_vendor_lib, search_curated_models,
    write_symbol_patches_atomic, ComponentClass, CstError, DiffLineKind, ParameterSeverity,
    ProbioConfig, SchematicComponent, SchematicError, SpatialIndex, SpecAssertion, SymbolPatch,
};

fn unique_temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "probio_kicad_{tag}_{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn parses_real_kicad_9_schematic_with_embedded_lib_symbols_and_nets() {
    let real_sch = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/rc-mosfet-test/rc-mosfet-test.kicad_sch");
    assert!(real_sch.exists(), "bundled KiCad 9 example must exist");
    let doc = load_hierarchical_schematic(&real_sch).expect("must parse real KiCad 9 schematic");
    assert!(doc.version >= 20_231_120);
    assert!(
        doc.lib_symbols.contains_key("Device:R")
            && doc.lib_symbols.contains_key("Device:C")
            && doc.lib_symbols.contains_key("Simulation_SPICE:NMOS"),
        "must extract embedded (lib_symbols ...) vector templates"
    );
    let r_sym = &doc.lib_symbols["Device:R"];
    assert!(!r_sym.graphics.is_empty());
    assert_eq!(r_sym.pins.len(), 2);

    assert!(
        doc.components.len() >= 5,
        "expected components in real schematic, got {}",
        doc.components.len()
    );
    assert!(!doc.wires.is_empty(), "expected wires in real schematic");
    assert!(!doc.nets.is_empty(), "expected resolved nets");
    assert!(
        doc.nets.iter().any(|n| n.is_ground),
        "must detect ground net `0`/`GND`"
    );

    // Every non-power placed component should have world pins connected to a net
    for c in &doc.components {
        if !c.is_power_symbol() && doc.lib_symbols.contains_key(&c.lib_id) {
            assert!(
                !c.pins.is_empty(),
                "component {} should have transformed pins",
                c.reference
            );
        }
    }

    // Spatial hit-testing on a real placed component must hit cleanly
    let first = &doc.components[0];
    let hit = doc
        .spatial_index
        .hit_test_component(first.x, first.y, &doc.components);
    assert!(hit.is_some(), "spatial index must hit placed component");

    // Parameter audit runs cleanly on real schematic
    let issues = audit_component_parameters(&doc.components);
    assert!(
        !issues.is_empty(),
        "real schematic without Tolerance/Power_Rating should surface audit advisories"
    );
}

#[test]
fn cst_patch_is_byte_identical_outside_changed_value_and_handles_special_escaping() {
    let bom_crlf = "\u{FEFF}(kicad_sch (version 20231120) (generator \"eeschema\")\r\n\t; custom user comment\r\n\t(symbol (lib_id \"Device:R\") (at 50 50 0)\r\n\t\t(exclude_from_sim no)\r\n\t\t(uuid \"aaaa-bbbb\")\r\n\t\t(property \"Reference\" \"R1\" (at 50 48 0))\r\n\t\t(property \"Value\" \"10k\" (at 50 52 0))\r\n\t)\r\n)\r\n";

    // No-op patch preserves every byte including UTF-8 BOM and CRLF
    let untouched = apply_symbol_patches_in_memory(bom_crlf, &[]).unwrap();
    assert_eq!(untouched.as_bytes(), bom_crlf.as_bytes());

    // Patch with quotes, backslashes, and Sim.Params preserves everything outside patched span
    let patched = apply_symbol_patches_in_memory(
        bom_crlf,
        &[
            SymbolPatch::SetProperty {
                symbol_uuid: "aaaa-bbbb".to_string(),
                property_name: "Sim.Params".to_string(),
                new_value: "ESR=10m note=\"bench\\1\"".to_string(),
            },
            SymbolPatch::SetExcludeFromSim {
                symbol_uuid: "aaaa-bbbb".to_string(),
                exclude: true,
            },
        ],
    )
    .unwrap();
    assert!(patched.starts_with('\u{FEFF}'));
    assert!(patched.contains("\r\n\t; custom user comment\r\n"));
    assert!(patched.contains("(exclude_from_sim yes)"));
    assert!(patched.contains(r#"(property "Sim.Params" "ESR=10m note=\"bench\\1\"""#));

    let diff = compute_contextual_diff(bom_crlf, &patched, 3);
    assert!(diff.iter().any(|l| l.kind == DiffLineKind::Added));
    assert!(diff.iter().any(|l| l.kind == DiffLineKind::Removed));

    // Legacy KiCad 5 `.sch` rejected with clear error
    let legacy = parse_kicad_sch_str(
        "EESchema Schematic File Version 4\n$EndSCHEMATC",
        Path::new("old.sch"),
    );
    assert!(matches!(legacy, Err(SchematicError::LegacyFormat)));

    // Non-allowlisted property rejected
    let bad = apply_symbol_patches_in_memory(
        bom_crlf,
        &[SymbolPatch::SetProperty {
            symbol_uuid: "aaaa-bbbb".to_string(),
            property_name: "Footprint".to_string(),
            new_value: "Resistor_SMD:R_0603".to_string(),
        }],
    );
    assert!(matches!(bad, Err(CstError::DisallowedProperty(_))));
}

#[test]
fn hierarchical_multi_instance_sheets_and_security_guards() {
    let dir = unique_temp_dir("hier");
    let sub = dir.join("channel.kicad_sch");
    let root = dir.join("top.kicad_sch");

    let sub_sch = r#"(kicad_sch (version 20231120)
      (symbol (lib_id "Device:R") (at 20 20 0)
        (uuid "sub-r1-uuid")
        (property "Reference" "R101" (at 20 18 0))
        (property "Value" "4.7k" (at 20 22 0))
      )
    )"#;
    fs::write(&sub, sub_sch).unwrap();

    // 4-channel reused sub-sheet (like Ch 1..Ch 4 audio amp)
    let root_sch = r#"(kicad_sch (version 20231120)
      (sheet (at 10 10) (size 20 20) (uuid "ch1")
        (property "Sheetname" "Ch 1" (at 10 8 0))
        (property "Sheetfile" "channel.kicad_sch" (at 10 32 0)))
      (sheet (at 40 10) (size 20 20) (uuid "ch2")
        (property "Sheetname" "Ch 2" (at 40 8 0))
        (property "Sheetfile" "channel.kicad_sch" (at 40 32 0)))
      (sheet (at 70 10) (size 20 20) (uuid "ch3")
        (property "Sheetname" "Ch 3" (at 70 8 0))
        (property "Sheetfile" "channel.kicad_sch" (at 70 32 0)))
      (sheet (at 100 10) (size 20 20) (uuid "ch4")
        (property "Sheetname" "Ch 4" (at 100 8 0))
        (property "Sheetfile" "channel.kicad_sch" (at 100 32 0)))
    )"#;
    fs::write(&root, root_sch).unwrap();

    let doc = load_hierarchical_schematic(&root).unwrap();
    assert_eq!(doc.sheets.len(), 5); // Root + 4 channels
    assert_eq!(doc.components.len(), 4);
    assert!(doc.components.iter().all(|c| c.shared_instance_count == 4));

    // Path traversal blocked
    let evil = dir.join("evil.kicad_sch");
    fs::write(
        &evil,
        r#"(kicad_sch (version 20231120)
          (sheet (at 10 10) (size 20 20) (uuid "bad")
            (property "Sheetname" "Escape" (at 10 8 0))
            (property "Sheetfile" "../../etc/passwd" (at 10 32 0))))"#,
    )
    .unwrap();
    assert!(matches!(
        load_hierarchical_schematic(&evil),
        Err(SchematicError::PathTraversal(_))
    ));

    // Cyclic sheet reference blocked
    let cyc_a = dir.join("a.kicad_sch");
    let cyc_b = dir.join("b.kicad_sch");
    fs::write(
        &cyc_a,
        r#"(kicad_sch (version 20231120)
          (sheet (at 10 10) (size 20 20) (uuid "u1")
            (property "Sheetname" "B" (at 10 8 0))
            (property "Sheetfile" "b.kicad_sch" (at 10 32 0))))"#,
    )
    .unwrap();
    fs::write(
        &cyc_b,
        r#"(kicad_sch (version 20231120)
          (sheet (at 10 10) (size 20 20) (uuid "u2")
            (property "Sheetname" "A" (at 10 8 0))
            (property "Sheetfile" "a.kicad_sch" (at 10 32 0))))"#,
    )
    .unwrap();
    assert!(matches!(
        load_hierarchical_schematic(&cyc_a),
        Err(SchematicError::SheetCycle(_))
    ));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn spatial_index_2000_components_hit_test_is_sub_tenth_millisecond() {
    let mut comps = Vec::with_capacity(2_000);
    for i in 0..2_000_u32 {
        let col = f64::from(i % 50) * 15.0;
        let row = f64::from(i / 50) * 12.0;
        comps.push(SchematicComponent {
            id: ComponentId(i),
            uuid: format!("u-{i}"),
            sheet_path: "/".to_string(),
            source_file: std::path::PathBuf::from("big.kicad_sch"),
            lib_id: "Device:R".to_string(),
            symbol: "Device:R".to_string(),
            reference: format!("R{}", i + 1),
            part: format!("R{}", i + 1),
            short_value: None,
            value: "10k".to_string(),
            about: String::new(),
            x: col,
            y: row,
            rotation_deg: 0.0,
            mirror_x: false,
            mirror_y: false,
            unit: 1,
            exclude_from_sim: false,
            dnp: false,
            properties: std::collections::HashMap::new(),
            pins: Vec::new(),
            shared_instance_count: 1,
            bbox_min: (col - 2.0, row - 3.0),
            bbox_max: (col + 2.0, row + 3.0),
            reference_spot: None,
            value_spot: None,
        });
    }
    let idx = SpatialIndex::build(&comps, &[]);

    // 1,000 hit-tests against 2,000 components
    let t0 = Instant::now();
    let mut hits = 0_usize;
    for q in 0..1_000_u32 {
        let target = (q * 2) % 2_000;
        let cx = f64::from(target % 50) * 15.0;
        let cy = f64::from(target / 50) * 12.0;
        if idx.hit_test_component(cx, cy, &comps) == Some(ComponentId(target)) {
            hits += 1;
        }
    }
    let elapsed_us = t0.elapsed().as_micros();
    assert_eq!(hits, 1_000);
    let per_query_us = elapsed_us / 1_000;
    // Budget: < 100 us (< 0.1 ms) per hit-test (even in debug mode this is typically 1-5 us!)
    assert!(
        per_query_us < 100,
        "spatial hit-test took {per_query_us} us/query (> 100 us budget)"
    );
}

#[test]
fn schema_enforcement_curated_search_vendor_lib_pcb_and_probio_toml() {
    // 1. Parameter audit catches missing values, SPICE 10M hazard, and unassigned active models
    let sch = r#"(kicad_sch (version 20231120)
      (symbol (lib_id "Device:R") (at 10 10 0) (uuid "r1")
        (property "Reference" "R1" (at 10 8 0))
        (property "Value" "R" (at 10 12 0)))
      (symbol (lib_id "Device:R") (at 20 10 0) (uuid "r2")
        (property "Reference" "R2" (at 20 8 0))
        (property "Value" "10M" (at 20 12 0))
        (property "Tolerance" "1%" (at 20 14 0))
        (property "Power_Rating" "0.25W" (at 20 16 0)))
      (symbol (lib_id "Device:C") (at 30 10 0) (uuid "c1")
        (property "Reference" "C1" (at 30 8 0))
        (property "Value" "100u" (at 30 12 0))
        (property "Sim.Params" "ESR=45m Vmax=25V" (at 30 14 0)))
      (symbol (lib_id "Transistor_FET:NMOS") (at 40 10 0) (uuid "q1")
        (property "Reference" "Q1" (at 40 8 0))
        (property "Value" "UNKNOWN_FET_999" (at 40 12 0)))
      (symbol (lib_id "Connector:TestPoint") (at 50 10 0) (uuid "tp1")
        (property "Reference" "TP1" (at 50 8 0))
        (property "Value" "TP" (at 50 12 0)))
    )"#;
    let doc = parse_kicad_sch_str(sch, Path::new("audit.kicad_sch")).unwrap();
    let issues = audit_component_parameters(&doc.components);

    // R1 missing value (blocking), R2 10M hazard (blocking), Q1 unassigned model (blocking), TP1 ignored!
    assert!(issues
        .iter()
        .any(|i| i.reference == "R1" && i.severity == ParameterSeverity::RequiredBeforeRun));
    assert!(issues
        .iter()
        .any(|i| i.reference == "R2" && i.suggested_fix.as_deref() == Some("10Meg")));
    assert!(issues
        .iter()
        .any(|i| i.reference == "Q1" && i.class == ComponentClass::Mosfet));
    assert!(!issues.iter().any(|i| i.reference == "TP1"));

    // Ratings & Sim.Params harvesting
    let c1 = doc.components.iter().find(|c| c.reference == "C1").unwrap();
    let ratings = harvest_ratings(c1);
    assert!((ratings.esr_ohm.unwrap() - 0.045).abs() < 1e-9);
    assert!((ratings.v_max_v.unwrap() - 25.0).abs() < 1e-9);

    // 2. Curated library spec fuzzy search
    assert!(find_curated_model("2n7002").is_some());
    let nmos60 = search_curated_models("nmos 60v");
    assert!(nmos60.iter().any(|m| m.name == "2N7002"));
    let schottky = search_curated_models("schottky 40v");
    assert!(schottky.iter().any(|m| m.name == "1N5819"));

    // 3. Multi-.subckt vendor .lib parser
    let lib = "
* TI OPA2134 Audio Op-Amp
* Pins: IN+ IN- V+ V- OUT
.SUBCKT OPA2134 1 2 3 4 5
R1 1 2 1T
.ENDS OPA2134

* Fast diode model
.MODEL DFAST D(IS=1e-9
+ RS=0.2 BV=100)
";
    let imported = parse_vendor_lib(lib);
    assert_eq!(imported.len(), 2);
    assert!(imported[0].is_subckt);
    assert_eq!(imported[0].name, "OPA2134");
    assert_eq!(imported[0].pins, vec!["1", "2", "3", "4", "5"]);
    assert!(imported[0].header_comments.contains("IN+ IN- V+ V- OUT"));
    assert!(!imported[1].is_subckt);
    assert_eq!(imported[1].name, "DFAST");
    assert!(imported[1].raw_block.contains("RS=0.2"));

    // 4. `.kicad_pcb` copper trace parasitic extractor
    let pcb = r#"(kicad_pcb (version 20240108)
      (net 0 "")
      (net 1 "SW_NODE")
      (net 2 "GND")
      (segment (start 0 0) (end 20 0) (width 0.5) (layer "F.Cu") (net 1))
      (segment (start 20 0) (end 20 10) (width 0.5) (layer "F.Cu") (net 1))
      (via (at 20 10) (size 0.8) (drill 0.4) (layers "F.Cu" "B.Cu") (net 1))
    )"#;
    let para = extract_pcb_parasitics(pcb).unwrap();
    assert_eq!(para.len(), 1);
    assert_eq!(para[0].net_name, "SW_NODE");
    assert!((para[0].total_length_mm - 30.0).abs() < 1e-6);
    assert_eq!(para[0].via_count, 1);
    assert!(para[0].resistance_ohm > 0.01 && para[0].resistance_ohm < 0.1);
    assert!(para[0].inductance_nh > 20.0);

    // 5. `probio.toml` forward-compatible unknown-field preservation & atomic write-back
    let dir = unique_temp_dir("cfg");
    let cfg_path = dir.join("probio.toml");
    let future_toml = r#"
schema_version = 1
notes_file = "probio-notes.md"
probes = ["V(out)", "I(R1)"]
future_feature_flag = true

[future_section]
custom_key = "keep_me"
"#;
    fs::write(&cfg_path, future_toml).unwrap();
    let mut cfg = ProbioConfig::load(&cfg_path).unwrap();
    cfg.specs.push(SpecAssertion {
        name: "Ripple < 50 mV".to_string(),
        expression: "Vpp(out)".to_string(),
        min: None,
        max: Some(0.05),
        unit: Some("V".to_string()),
        analysis: None,
    });
    cfg.save(&cfg_path).unwrap();
    let reloaded = fs::read_to_string(&cfg_path).unwrap();
    assert!(reloaded.contains("future_feature_flag = true"));
    assert!(reloaded.contains("custom_key = \"keep_me\""));
    assert!(reloaded.contains("Ripple < 50 mV"));

    // Atomic write-back check with live hash verification
    let sch_path = dir.join("board.kicad_sch");
    fs::write(&sch_path, sch).unwrap();
    let hash = content_hash_fnv64(sch.as_bytes());
    let outcome = write_symbol_patches_atomic(
        &sch_path,
        &dir,
        hash,
        &[SymbolPatch::SetProperty {
            symbol_uuid: "r1".to_string(),
            property_name: "Value".to_string(),
            new_value: "10k".to_string(),
        }],
    )
    .unwrap();
    assert!(outcome.backup_path.exists());
    assert_ne!(outcome.new_hash, hash);

    let _ = fs::remove_dir_all(&dir);
}

/// The mixer project uses one sheet file several times; the hierarchy project nests sheets.
fn copy_wild_project(folder: &str, tag: &str) -> std::path::PathBuf {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../probio-sim/tests/wild_kicad_corpus")
        .join(folder);
    let dst = std::env::temp_dir().join(format!("probio_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dst);
    std::fs::create_dir_all(&dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap().flatten() {
        std::fs::copy(entry.path(), dst.join(entry.file_name())).unwrap();
    }
    dst
}

fn set_value(uuid: &str, value: &str) -> probio_kicad::SymbolPatch {
    probio_kicad::SymbolPatch::SetProperty {
        symbol_uuid: uuid.to_string(),
        property_name: "Value".to_string(),
        new_value: value.to_string(),
    }
}

#[test]
fn edits_on_sub_sheets_are_written_to_the_sheet_that_holds_the_part() {
    use probio_kicad::{load_hierarchical_schematic, plan_project_patches, write_project_patches};
    let dir = copy_wild_project("03_kicad_complex_hierarchy", "subsheet_sync");
    let root = dir.join("complex_hierarchy.kicad_sch");
    let doc = load_hierarchical_schematic(&root).unwrap();
    let on_root = doc.components.iter().find(|c| c.sheet_path == "/").unwrap();
    let on_sub = doc
        .components
        .iter()
        .find(|c| c.sheet_path != "/" && c.reference.starts_with('R'))
        .unwrap();

    let patches = [
        set_value(&on_sub.uuid, "123k"),
        set_value(&on_root.uuid, "77"),
    ];
    let plan = plan_project_patches(&doc, &patches).unwrap();
    assert_eq!(plan.len(), 2);
    let root_before = std::fs::read_to_string(&root).unwrap();
    assert_eq!(plan.iter().filter(|f| f.old_text == root_before).count(), 1);
    write_project_patches(&dir, &plan).unwrap();

    let again = load_hierarchical_schematic(&root).unwrap();
    let value = |uuid: &str| {
        let c = again.components.iter().find(|c| c.uuid == uuid).unwrap();
        c.value.clone()
    };
    assert_eq!(value(&on_sub.uuid), "123k");
    assert_eq!(value(&on_root.uuid), "77");

    // `doc` is now out of date, so planning from it again must refuse rather than overwrite.
    assert!(matches!(
        plan_project_patches(&doc, &patches),
        Err(probio_kicad::CstError::StaleFileHash(_))
    ));
    // Copies of a part share one symbol: two different values cannot both be written.
    let clash = [set_value(&on_sub.uuid, "1k"), set_value(&on_sub.uuid, "2k")];
    assert!(matches!(
        plan_project_patches(&again, &clash),
        Err(probio_kicad::CstError::ConflictingInstances { .. })
    ));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_bare_file_name_has_the_current_folder_as_parent() {
    use std::path::Path;
    assert_eq!(
        probio_kicad::parent_dir(Path::new("board.kicad_sch")),
        Path::new(".")
    );
    assert_eq!(
        probio_kicad::parent_dir(Path::new("a/b.kicad_sch")),
        Path::new("a")
    );
}

#[test]
fn every_sub_sheet_keeps_its_drawing_with_nets_shared_across_the_project() {
    let dir = copy_wild_project("04_kicad_multichannel_mixer", "sheet_views");
    let doc = probio_kicad::load_hierarchical_schematic(&dir.join("multichannel_mixer.kicad_sch"))
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();

    // Each copy uses the references KiCad shows for it: unique, and with no invented suffix.
    let mut refs: Vec<_> = doc
        .components
        .iter()
        .filter(|c| c.sheet_path != "/" && c.unit == 1 && !c.reference.starts_with('#'))
        .map(|c| c.reference.as_str())
        .collect();
    assert!(refs.iter().all(|r| !r.contains('_')), "{refs:?}");
    let count = refs.len();
    refs.sort_unstable();
    refs.dedup();
    assert_eq!(refs.len(), count);

    assert_eq!(doc.sheet_symbols.len(), 4);
    assert_eq!(doc.sub_sheets.len(), 4);
    for symbol in &doc.sheet_symbols {
        let view = doc
            .sub_sheets
            .iter()
            .find(|v| v.path == symbol.path)
            .unwrap();
        assert_eq!(
            (view.name.as_str(), view.parent.as_str()),
            (symbol.name.as_str(), "/")
        );
        // Every channel's output joins the others at the mixer's input.
        let out = symbol.pins.iter().find(|p| p.name == "OUT").unwrap();
        assert_eq!(out.net, doc.sheet_symbols[0].pins[0].net);
        assert!(out.net.is_some());
        assert!(symbol.w > 0.0 && !symbol.pins.is_empty() && !view.wires.is_empty());
        assert!(doc.components.iter().any(|c| c.sheet_path == view.path));
        assert!(view
            .wires
            .iter()
            .all(|w| w.net.map_or(true, |n| (n.0 as usize) < doc.nets.len())));
        // The hierarchical label inside and the wire on its pin outside are the same net.
        let pin = &symbol.pins[0];
        let inside = view
            .labels
            .iter()
            .find(|l| l.name == pin.name)
            .unwrap()
            .net
            .unwrap();
        assert!(doc.wires.iter().any(|w| w.net == Some(inside)));
    }
}

/// Two channels reuse one sheet, which itself contains a sheet called `Filter`.
#[test]
fn nested_copies_of_a_sheet_do_not_share_net_names() {
    let dir = std::env::temp_dir().join(format!("probio_nested_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sheet = |uuid: &str, name: &str, file: &str, y: u32| {
        format!(
            "(sheet (at 10 {y}) (size 20 10) (uuid \"{uuid}\") (property \"Sheetname\" \"{name}\" (at 0 0 0)) (property \"Sheetfile\" \"{file}\" (at 0 0 0)))"
        )
    };
    let write = |name: &str, body: String| {
        std::fs::write(
            dir.join(name),
            format!("(kicad_sch (version 20231120) {body})"),
        )
        .unwrap();
    };
    write(
        "top.kicad_sch",
        sheet("a", "CH1", "ch.kicad_sch", 10) + &sheet("b", "CH2", "ch.kicad_sch", 40),
    );
    write("ch.kicad_sch", sheet("f", "Filter", "filter.kicad_sch", 10));
    write(
        "filter.kicad_sch",
        "(wire (pts (xy 10 10) (xy 20 10)) (uuid \"w\")) (label \"mid\" (at 10 10 0) (uuid \"l\"))"
            .to_string(),
    );
    let doc = probio_kicad::load_hierarchical_schematic(&dir.join("top.kicad_sch")).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();

    let names: Vec<_> = doc.nets.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["CH1_Filter_mid", "CH2_Filter_mid"]);
    let nested: Vec<_> = doc
        .sub_sheets
        .iter()
        .filter(|v| v.name == "Filter")
        .collect();
    assert_eq!(nested.len(), 2);
    assert_eq!(
        (nested[0].path.as_str(), nested[0].parent.as_str()),
        ("/a/f", "/a")
    );
}

#[test]
fn units_of_a_chip_have_their_own_names_and_stay_one_part() {
    use probio_kicad::audit_component_parameters;
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../probio-sim/tests/wild_kicad_corpus");
    let mixer = probio_kicad::load_hierarchical_schematic(
        &corpus.join("04_kicad_multichannel_mixer/multichannel_mixer.kicad_sch"),
    )
    .unwrap();
    let esp = probio_kicad::load_hierarchical_schematic(
        &corpus.join("06_olimex_esp32_poe/ESP32-PoE_Rev_M2.kicad_sch"),
    )
    .unwrap();

    // Every name in a project leads to exactly one symbol.
    for doc in [&mixer, &esp] {
        let mut names = std::collections::HashSet::new();
        for c in doc.components.iter().filter(|c| !c.part.starts_with('#')) {
            assert!(names.insert(&c.reference), "{} twice", c.reference);
        }
    }
    let named = |doc: &probio_kicad::SchematicDocument, name: &str| {
        doc.components
            .iter()
            .find(|c| c.reference == name)
            .cloned()
            .unwrap_or_else(|| panic!("no {name}"))
    };
    let (a, b) = (named(&mixer, "IC2A"), named(&mixer, "IC2B"));
    assert_eq!((a.part.as_str(), a.unit, b.unit), ("IC2", 1, 2));
    assert_eq!(mixer.units_of(a.id), [a.id, b.id]);
    assert_eq!(esp.units_of(named(&esp, "RM2C").id).len(), 4);

    // One symbol still carries R45 from another project; this project calls it something else.
    assert!(!esp.components.iter().any(|c| c.reference == "R45_2"));
    let issues = audit_component_parameters(&esp.components);
    assert!(issues.iter().all(|i| i.field != "Reference"));
    // One chip, one entry per problem.
    let rm2 = issues
        .iter()
        .filter(|i| i.reference.starts_with("RM2") && i.field == "Tolerance");
    assert_eq!(rm2.count(), 1);
}

#[test]
fn copies_of_a_sheet_can_each_hold_another_unit_of_one_chip() {
    let dir = std::env::temp_dir().join(format!("probio_unit_copies_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("root.kicad_sch"),
        r#"(kicad_sch (version 20231120) (uuid "root")
          (sheet (at 10 10) (size 20 20) (uuid "s1")
            (property "Sheetname" "A") (property "Sheetfile" "ch.kicad_sch"))
          (sheet (at 50 10) (size 20 20) (uuid "s2")
            (property "Sheetname" "B") (property "Sheetfile" "ch.kicad_sch")))"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("ch.kicad_sch"),
        r#"(kicad_sch (version 20231120) (uuid "ch")
          (lib_symbols (symbol "Dual"
            (symbol "Dual_1_1" (pin output line (at 0 0 0) (length 1) (name "OUTA") (number "1")))
            (symbol "Dual_2_1" (pin output line (at 0 0 0) (length 1) (name "OUTB") (number "7")))))
          (symbol (lib_id "Dual") (at 20 20 0) (unit 1) (uuid "u")
            (property "Reference" "U1") (property "Value" "X")
            (instances (project "p"
              (path "/root/s1" (reference "U1") (unit 1))
              (path "/root/s2" (reference "U1") (unit 2))))))"#,
    )
    .unwrap();
    let doc = probio_kicad::load_hierarchical_schematic(&dir.join("root.kicad_sch")).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let seen: Vec<_> = doc
        .components
        .iter()
        .map(|c| {
            let pin = &doc.pins[c.pins[0].0 as usize];
            (c.reference.as_str(), pin.number.as_str())
        })
        .collect();
    assert_eq!(seen, [("U1A", "1"), ("U1B", "7")]);
}

#[test]
fn two_parts_with_one_reference_are_reported_and_kept_apart() {
    let part = |uuid: &str, reference: &str| {
        format!(
            r#"(symbol (lib_id "Device:R") (at 20 20 0) (unit 1) (uuid "{uuid}")
              (property "Reference" "{reference}") (property "Value" "1k"))"#
        )
    };
    let src = format!(
        "(kicad_sch (version 20231120) {} {} {} {})",
        part("a", "R1"),
        part("b", "R1"),
        part("c", "R?"),
        part("d", "R?")
    );
    let doc = probio_kicad::parse_kicad_sch_str(&src, std::path::Path::new("x.kicad_sch")).unwrap();
    let names: Vec<_> = doc
        .components
        .iter()
        .map(|c| c.reference.as_str())
        .collect();
    assert_eq!(names, ["R1", "R1_2", "R?", "R?_2"]);
    assert_eq!(doc.units_of(doc.components[0].id).len(), 1);
    let issues = probio_kicad::audit_component_parameters(&doc.components);
    let named: Vec<_> = issues
        .iter()
        .filter(|i| i.field == "Reference")
        .map(|i| i.reference.as_str())
        .collect();
    assert_eq!(named, ["R1_2"]);
}

#[test]
fn a_value_is_written_to_every_unit_of_the_chip() {
    use probio_kicad::{load_hierarchical_schematic, plan_project_patches, write_project_patches};
    let dir = copy_wild_project("06_olimex_esp32_poe", "unit_sync");
    let path = dir.join("ESP32-PoE_Rev_M2.kicad_sch");
    let doc = load_hierarchical_schematic(&path).unwrap();
    let one = doc
        .components
        .iter()
        .find(|c| c.reference == "RM2C")
        .unwrap();
    let plan = plan_project_patches(&doc, &[set_value(&one.uuid, "4k7")]).unwrap();
    write_project_patches(&dir, &plan).unwrap();
    let again = load_hierarchical_schematic(&path).unwrap();
    let values: Vec<_> = again
        .components
        .iter()
        .filter(|c| c.part == "RM2")
        .map(|c| c.value.as_str())
        .collect();
    assert_eq!(values, ["4k7"; 4]);

    // KiCad marks an open schematic with a lock file beside it.
    assert_eq!(probio_kicad::open_in_kicad([path.as_path()]), None);
    std::fs::write(dir.join("~ESP32-PoE_Rev_M2.kicad_sch.lck"), "{}").unwrap();
    assert_eq!(
        probio_kicad::open_in_kicad([path.as_path()]),
        Some(path.as_path())
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_symbol_altered_on_one_sheet_keeps_its_own_drawing_and_pins() {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../probio-sim/tests/wild_kicad_corpus");
    let doc = probio_kicad::load_hierarchical_schematic(
        &corpus.join("04_kicad_multichannel_mixer/multichannel_mixer.kicad_sch"),
    )
    .unwrap();
    for c in &doc.components {
        assert!(
            doc.lib_symbols.contains_key(&c.symbol),
            "{} has no drawing",
            c.reference
        );
    }
    let r4 = doc.components.iter().find(|c| c.reference == "R4").unwrap();
    assert_eq!(
        (r4.short_value.as_deref(), r4.value.len() > 10),
        (Some("10K"), true)
    );
    // The output jack is wired to C4; KiCad's own netlist says so.
    let jack = doc.components.iter().find(|c| c.reference == "J6").unwrap();
    let tip = jack
        .pins
        .iter()
        .map(|p| &doc.pins[p.0 as usize])
        .find(|p| p.number == "T")
        .unwrap();
    let on_net = &doc.nets[tip.net.unwrap().0 as usize].pins;
    assert!(on_net.iter().any(|p| {
        let pin = &doc.pins[p.0 as usize];
        doc.components[pin.component.0 as usize].reference == "C4" && pin.number == "2"
    }));
}
