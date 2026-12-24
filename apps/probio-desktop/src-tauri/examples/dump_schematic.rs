//! Print a parsed schematic as JSON: a built-in circuit id, or a `.kicad_sch` path.
//! `ui-tests/webkit/run.sh` uses it to feed the real UI with real documents.

#[allow(dead_code)]
#[path = "../src/demos.rs"]
mod demos;

use std::path::Path;

fn main() {
    let arg = std::env::args()
        .nth(1)
        .expect("circuit id or .kicad_sch path");
    let doc = demos::demo_schematic_source(&arg).map_or_else(
        || probio_kicad::load_hierarchical_schematic(Path::new(&arg)),
        |src| probio_kicad::parse_kicad_sch_str(src, Path::new("demo.kicad_sch")),
    );
    let doc = doc.expect("schematic loads");
    println!("{}", serde_json::to_string(&doc).expect("serializes"));
}
