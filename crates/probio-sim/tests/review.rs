//! Design Review: that it says what the tools say, worst first, and what it left out.

use std::path::Path;

use probio_kicad::layout::read_layout;
use probio_kicad::{parse_kicad_sch_str, Assumptions, SchematicDocument};
use probio_sim::copper::review::{rank, review, Area, Reviewed};
use probio_sim::BoardCopper;

fn empty() -> (SchematicDocument, BoardCopper) {
    let doc = parse_kicad_sch_str(
        "(kicad_sch (version 20231120) (lib_symbols))",
        Path::new("t.kicad_sch"),
    )
    .unwrap();
    let board = r#"(kicad_pcb (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) (net 0 ""))"#;
    (doc, BoardCopper::new(read_layout(board).unwrap()))
}

#[test]
fn an_empty_board_is_not_called_fine() {
    let (doc, copper) = empty();
    let of = Reviewed {
        doc: &doc,
        copper: &copper,
        flows: None,
        plot: None,
        given: &Assumptions::default(),
    };
    for area in Area::ALL {
        let r = review(area, of, &mut || true).unwrap();
        println!("{r:?}");
        assert!(!r.left_out.is_empty() || r.judged.iter().all(|j| rank(j.verdict) == 2));
        assert!(
            review(area, of, &mut || false).is_none(),
            "it can be stopped"
        );
    }
}
