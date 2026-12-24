//! Sheets saved as KiCad design blocks, and their limits in the next project.

use std::fs;
use std::path::{Path, PathBuf};

use probio_kicad::design_block::{block_libraries, limits_on_sheets, save_block, BlockError};
use probio_kicad::{load_hierarchical_schematic, SchematicDocument, SpecAssertion};

fn corpus(name: &str) -> SchematicDocument {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../probio-sim/tests/wild_kicad_corpus")
        .join(name);
    load_hierarchical_schematic(&path).unwrap()
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("probio_block_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn limit(name: &str, expression: &str, min: Option<f64>, max: Option<f64>) -> SpecAssertion {
    SpecAssertion {
        name: name.into(),
        expression: expression.into(),
        min,
        max,
        unit: None,
        analysis: None,
    }
}

/// Net of a label on a sheet.
fn net(doc: &SchematicDocument, sheet: usize, label: &str) -> String {
    let id = doc.sub_sheets[sheet]
        .labels
        .iter()
        .find(|l| l.name == label)
        .and_then(|l| l.net)
        .unwrap();
    doc.nets[id.0 as usize].name.clone()
}

#[test]
fn a_block_takes_its_limits_to_another_project() {
    let mixer = corpus("04_kicad_multichannel_mixer/multichannel_mixer.kicad_sch");
    let sheet = &mixer.sub_sheets[0];
    let label = sheet.labels.iter().find(|l| l.net.is_some()).unwrap();
    let here = net(&mixer, 0, &label.name);
    let part = mixer
        .components
        .iter()
        .find(|c| c.sheet_path == sheet.path && c.reference.starts_with('R'))
        .unwrap();
    let limits = [
        SpecAssertion {
            unit: Some("mV".into()),
            analysis: Some("tran".into()),
            ..limit(
                "Ripple: worst",
                &format!("vpp(V({here}))"),
                None,
                Some(50.0),
            )
        },
        limit(
            "Current",
            &format!("max(I({}))", part.reference),
            None,
            Some(0.1),
        ),
        limit("Elsewhere", "V(not_on_this_sheet)", Some(1.0), None),
    ];

    let library = folder("travel").join("Mine.kicad_blocks");
    let save = |replace| {
        save_block(
            &library,
            "Channel",
            "One \"strip\"",
            &mixer,
            &sheet.path,
            &limits,
            replace,
        )
    };
    let saved = save(false).unwrap();
    assert_eq!(
        (saved.limits, saved.left_behind),
        (1, vec!["Current".to_string()])
    );
    assert_eq!(
        save(false).unwrap_err(),
        BlockError::Exists("Channel".into())
    );
    save(true).unwrap();

    let block = library.join("Channel.kicad_block");
    let info: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(block.join("Channel.json")).unwrap()).unwrap();
    assert_eq!(info["description"], "One \"strip\"");

    // The next project has it twice.
    let next = library.parent().unwrap();
    fs::copy(
        block.join("Channel.kicad_sch"),
        next.join("channel.kicad_sch"),
    )
    .unwrap();
    let sheets = ["Left", "Right"]
        .iter()
        .enumerate()
        .map(|(i, name)| {
            format!(
                "(sheet (at {} 50) (size 20 20) (uuid \"s{i}\") (property \"Sheetname\" \"{name}\" (at 0 0 0)) (property \"Sheetfile\" \"channel.kicad_sch\" (at 0 0 0)))",
                50 + 50 * i
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    let root = next.join("next.kicad_sch");
    fs::write(
        &root,
        format!("(kicad_sch (version 20231120) (generator \"eeschema\") (uuid \"r\") (paper \"A4\") (lib_symbols) {sheets})"),
    )
    .unwrap();
    let doc = load_hierarchical_schematic(&root).unwrap();
    let offered = limits_on_sheets(&doc, &[]);
    assert_eq!(
        offered[0].expression,
        format!("vpp(V({}))", net(&doc, 0, &label.name))
    );
    assert_eq!(
        (
            offered[0].max,
            offered[0].unit.as_deref(),
            offered[0].analysis.as_deref()
        ),
        (Some(50.0), Some("mV"), Some("tran"))
    );
    assert_eq!(offered[0].name, "Ripple: worst");
    if label.kind != probio_kicad::LabelKind::Global {
        assert_eq!(offered[1].name, "Right Ripple: worst");
        assert_ne!(offered[0].expression, offered[1].expression);
    }
    assert_eq!(limits_on_sheets(&doc, &offered), []);

    // Saved again with nothing to check, the old limits are gone.
    let again = save_block(
        &library,
        "Channel",
        "",
        &doc,
        &doc.sub_sheets[0].path,
        &[],
        true,
    )
    .unwrap();
    assert!(!fs::read_to_string(again.folder.join("Channel.kicad_sch"))
        .unwrap()
        .contains("Probio limits"));
    fs::remove_dir_all(next).unwrap();
}

#[test]
fn what_can_not_be_a_block_says_why() {
    let mixer = corpus("04_kicad_multichannel_mixer/multichannel_mixer.kicad_sch");
    let library = folder("refused");
    let save = |name: &str, path: &str| {
        save_block(&library, name, "", &mixer, path, &[], false)
            .unwrap_err()
            .to_string()
    };
    assert!(save("Mixer", "/").contains("others inside"));
    assert!(save("../out", &mixer.sub_sheets[0].path).contains("can't be empty"));
    assert_eq!(fs::read_dir(&library).unwrap().count(), 0);
    fs::remove_dir_all(library).unwrap();
}

#[test]
fn libraries_come_from_the_newest_kicad() {
    let settings = folder("settings");
    let blocks = settings.join("My.kicad_blocks");
    fs::create_dir_all(&blocks).unwrap();
    for (version, name) in [("9.0", "Old"), ("10.0", "New")] {
        fs::create_dir_all(settings.join(version)).unwrap();
        let uri = blocks.display().to_string().replace('\\', "/");
        fs::write(
            settings.join(version).join("design-block-lib-table"),
            format!("(design_block_lib_table (version 7) (lib (name \"KiCad\") (type \"Table\") (uri \"{uri}\")) (lib (name \"{name}\") (type \"KiCad\") (uri \"{uri}\")) (lib (name \"Gone\") (type \"KiCad\") (uri \"/no/such/folder\")))"),
        )
        .unwrap();
    }
    let found = block_libraries(&settings);
    assert_eq!(
        found.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(),
        ["New"]
    );
    fs::remove_dir_all(settings).unwrap();
}
